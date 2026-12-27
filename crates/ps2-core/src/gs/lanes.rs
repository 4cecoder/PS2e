//! Worker threads that draw queued primitives while the GS thread goes on
//! decoding the next ones.
//!
//! The screen is cut into [`LANES`] sets of row bands. A chunk of primitives
//! is drawn once per lane, each time for the rows of that lane only, and a
//! lane draws the chunks in the order they were submitted. So every pixel
//! sees its primitives in order, whichever thread draws it, and lanes need
//! no locks between them. The caller may only submit primitives together
//! when none reads what another writes (see `SoftRaster::enqueue`); to pass
//! such a point it waits with [`LanePool::join`].
//!
//! Any thread may take any lane that has work. The performance and
//! efficiency cores of one machine differ in speed, so a fixed lane per
//! thread would make every join wait for the slowest core.

use super::raster::{Chunk, Scratch, draw_chunk};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// Row sets the screen is cut into. More than there are threads, so that a
/// thread that finishes early finds another lane to take.
pub(super) const LANES: usize = 16;
/// Chunks that may be waiting; a power of two.
const RING: usize = 64;
/// Checks for new work before a worker goes to sleep. Work arrives every few
/// microseconds within a frame, and waking a thread costs more than that.
const SPINS: u32 = 2000;

/// One lane. Aligned so that two lanes never share a cache line.
#[repr(align(128))]
struct Lane {
    busy: AtomicBool,
    /// Chunks this lane has drawn, counted since the pool started.
    done: AtomicUsize,
    /// Used by whoever holds `busy`, and by the GS thread after a join.
    scratch: UnsafeCell<Scratch>,
}

struct Shared {
    lanes: [Lane; LANES],
    /// Chunk `n` is in slot `n % RING`. A slot is written only while every
    /// lane is past the chunk it held.
    ring: [UnsafeCell<Chunk>; RING],
    submitted: AtomicUsize,
    /// Workers asleep. This and `waking` change only under `gate`.
    sleepers: AtomicUsize,
    /// A worker was woken and has not looked for work yet.
    waking: AtomicBool,
    stop: AtomicBool,
    failed: AtomicBool,
    gate: Mutex<()>,
    wake: Condvar,
}

// SAFETY: `scratch` and `ring` are handed between threads as their comments
// say, with release stores of `done`, `busy` and `submitted` and acquire
// loads on the other side.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    /// Wake one sleeping worker, unless one is already on its way. It wakes
    /// the next, so that the GS thread pays for one wake-up at most.
    fn wake_one(&self) {
        if self.sleepers.load(Ordering::SeqCst) == 0 || self.waking.load(Ordering::SeqCst) {
            return;
        }
        let _guard = self.gate.lock().unwrap();
        if self.sleepers.load(Ordering::SeqCst) > 0 && !self.waking.swap(true, Ordering::SeqCst) {
            self.wake.notify_one();
        }
    }

    fn any_work(&self) -> bool {
        let n = self.submitted.load(Ordering::SeqCst);
        self.lanes.iter().any(|l| l.done.load(Ordering::Relaxed) < n && !l.busy.load(Ordering::Relaxed))
    }

    /// Draw everything waiting in one free lane. False = no lane to take.
    fn help(&self, from: usize) -> bool {
        for i in 0..LANES {
            let n = (from + i) % LANES;
            let lane = &self.lanes[n];
            if lane.done.load(Ordering::Relaxed) >= self.submitted.load(Ordering::Acquire) || lane.busy.swap(true, Ordering::Acquire) {
                continue;
            }
            let mut done = lane.done.load(Ordering::Relaxed);
            let had_work = done < self.submitted.load(Ordering::Acquire);
            while done < self.submitted.load(Ordering::Acquire) {
                // SAFETY: `busy` is ours, and the slot is not reused before
                // this lane's `done` passes it.
                let (chunk, scratch) = unsafe { (&*self.ring[done % RING].get(), &mut *lane.scratch.get()) };
                let run = std::panic::AssertUnwindSafe(|| draw_chunk(chunk, n, scratch));
                if std::panic::catch_unwind(run).is_err() {
                    self.failed.store(true, Ordering::Relaxed);
                }
                done += 1;
                lane.done.store(done, Ordering::Release);
            }
            lane.busy.store(false, Ordering::Release);
            if had_work {
                return true;
            }
        }
        false
    }

    fn work(&self, id: usize) {
        crate::thread_priority::raise();
        let from = id * LANES / 3;
        let mut spins = 0;
        while !self.stop.load(Ordering::Relaxed) {
            if self.help(from) {
                spins = 0;
                continue;
            }
            spins += 1;
            if spins < SPINS {
                std::hint::spin_loop();
                continue;
            }
            spins = 0;
            let seen = self.submitted.load(Ordering::SeqCst);
            let mut guard = self.gate.lock().unwrap();
            self.sleepers.fetch_add(1, Ordering::SeqCst);
            // `submit` looks at `sleepers` after raising `submitted`, so
            // either it sees this thread or this thread sees the chunk.
            if self.submitted.load(Ordering::SeqCst) == seen && !self.stop.load(Ordering::SeqCst) {
                guard = self.wake.wait(guard).unwrap();
                self.waking.store(false, Ordering::SeqCst);
            }
            self.sleepers.fetch_sub(1, Ordering::SeqCst);
            drop(guard);
            if self.any_work() {
                self.wake_one();
            }
        }
    }

    fn all_past(&self, n: usize) -> bool {
        self.lanes.iter().all(|l| l.done.load(Ordering::Acquire) >= n)
    }
}

pub(super) struct LanePool {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    /// Chunks submitted since the last join.
    waiting: bool,
}

impl LanePool {
    pub(super) fn new() -> Self {
        let shared = Arc::new(Shared {
            lanes: std::array::from_fn(|_| Lane { busy: AtomicBool::new(false), done: AtomicUsize::new(0), scratch: UnsafeCell::default() }),
            ring: std::array::from_fn(|_| UnsafeCell::default()),
            submitted: AtomicUsize::new(0),
            sleepers: AtomicUsize::new(0),
            waking: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            gate: Mutex::new(()),
            wake: Condvar::new(),
        });
        // The emulator thread and the GS thread, which helps while it
        // waits, need a core each.
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        // Past six workers they mostly wait for each other's cache lines.
        let threads = (0..cores.saturating_sub(2).clamp(1, 6))
            .map(|id| {
                let shared = shared.clone();
                std::thread::Builder::new().name(format!("gs-draw-{id}")).spawn(move || shared.work(id)).expect("failed to spawn a GS worker")
            })
            .collect();
        Self { shared, threads, waiting: false }
    }

    /// Whether anything was submitted since the last [`LanePool::join`].
    pub(super) fn waiting(&self) -> bool {
        self.waiting
    }

    /// Hand a chunk to the workers. `fill` writes it over an old one, whose
    /// buffers it can reuse.
    pub(super) fn submit(&mut self, fill: impl FnOnce(&mut Chunk)) {
        let s = &*self.shared;
        let n = s.submitted.load(Ordering::Relaxed);
        if n >= RING {
            self.wait_past(n - RING + 1);
        }
        // SAFETY: every lane is past the chunk that was in this slot, and
        // none looks at the new one before `submitted` says so.
        fill(unsafe { &mut *s.ring[n % RING].get() });
        s.submitted.store(n + 1, Ordering::SeqCst);
        s.wake_one();
        self.waiting = true;
    }

    fn wait_past(&self, n: usize) {
        let mut spins = 0u32;
        while !self.shared.all_past(n) {
            if self.shared.help(0) {
                continue;
            }
            spins += 1;
            if spins < SPINS { std::hint::spin_loop() } else { std::thread::yield_now() }
        }
    }

    /// Wait until everything submitted is drawn, then give `each` the
    /// scratch of every lane.
    pub(super) fn join(&mut self, mut each: impl FnMut(&mut Scratch)) {
        self.wait_past(self.shared.submitted.load(Ordering::Relaxed));
        self.waiting = false;
        for l in &self.shared.lanes {
            // SAFETY: no lane has work, and only a lane with work touches
            // its scratch.
            each(unsafe { &mut *l.scratch.get() });
        }
        assert!(!self.shared.failed.load(Ordering::Relaxed), "a GS worker panicked");
    }
}

impl Drop for LanePool {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        drop(self.shared.gate.lock());
        self.shared.wake.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
