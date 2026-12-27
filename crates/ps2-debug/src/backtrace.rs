//! Best-effort call-stack walk by prologue scanning.
//!
//! Games built without frame pointers leave no unwind data, so this reads the
//! code: a function's `addiu sp,sp,-N` gives its frame size and an
//! `sd/sw/sq ra,off(sp)` says where the return address went. It follows
//! only straight-line code from the function entry to the stop address, so
//! it is wrong for functions that adjust sp conditionally or dynamically,
//! and for code reached by `jr` tail calls. Treat the result as a lead.

/// One frame of the walk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub pc: u32,
    /// Stack pointer inside this frame, after its prologue.
    pub sp: u32,
    /// Start of the function containing `pc`, when it was found.
    pub func: Option<u32>,
}

/// Furthest back from a pc the scan looks for a function's prologue.
const SCAN_BACK: u32 = 0x2000;

/// Most instructions scanned forward from a function entry.
const SCAN_FWD: u32 = 0x2000 / 4;

fn is_sp_adjust(w: u32) -> Option<i32> {
    // addiu / daddiu sp,sp,imm
    (matches!(w >> 26, 9 | 25) && (w >> 21) & 31 == 29 && (w >> 16) & 31 == 29)
        .then_some(w as u16 as i16 as i32)
}

/// `(save, off)` for a store of ra to sp; `(restore, off)` for a load.
fn ra_access(w: u32) -> Option<(bool, i32)> {
    if (w >> 21) & 31 != 29 || (w >> 16) & 31 != 31 {
        return None;
    }
    let off = w as u16 as i16 as i32;
    match w >> 26 {
        0x3F | 0x2B | 0x1F => Some((true, off)),
        0x37 | 0x23 | 0x1E => Some((false, off)),
        _ => None,
    }
}

struct Scan {
    /// Bytes of frame allocated by the prologue instructions before the stop.
    frame: u32,
    save_off: Option<i32>,
    restored: bool,
}

fn scan_function(start: u32, limit: u32, read: &mut dyn FnMut(u32) -> Option<u32>) -> Scan {
    let mut s = Scan { frame: 0, save_off: None, restored: false };
    let mut a = start;
    for _ in 0..SCAN_FWD {
        if a >= limit {
            break;
        }
        let Some(w) = read(a) else { break };
        if let Some(imm) = is_sp_adjust(w) {
            s.frame = (s.frame as i64 - i64::from(imm)).max(0) as u32;
        } else if let Some((save, off)) = ra_access(w) {
            if save {
                s.save_off.get_or_insert(off);
            } else if s.save_off.is_some() {
                s.restored = true;
            }
        }
        a = a.wrapping_add(4);
    }
    s
}

/// The entry of the function containing `pc`: `known` if the caller has a
/// symbol for it, else the nearest frame-allocating instruction before it.
fn find_start(pc: u32, known: Option<u32>, read: &mut dyn FnMut(u32) -> Option<u32>) -> Option<u32> {
    if known.is_some() {
        return known;
    }
    let mut a = pc;
    while pc.wrapping_sub(a) < SCAN_BACK && a >= 4 {
        a -= 4;
        if let Some(w) = read(a)
            && is_sp_adjust(w).is_some_and(|i| i < 0)
        {
            return Some(a);
        }
    }
    None
}

/// Walk up to `max` frames from the current `pc`/`sp`/`ra`. `symbol_start`
/// gives a function's entry when a symbol table knows it; `read` fetches a
/// little-endian word of the target's memory (the low word of 64-bit saves).
pub fn walk(
    pc: u32,
    sp: u32,
    ra: u32,
    max: usize,
    symbol_start: &dyn Fn(u32) -> Option<u32>,
    read: &mut dyn FnMut(u32) -> Option<u32>,
) -> Vec<Frame> {
    let mut frames = Vec::new();
    let (mut pc, mut sp, mut ra_reg) = (pc, sp, Some(ra));
    while frames.len() < max {
        // A caller's pc is its return address; the call is the instruction
        // before the delay slot, which is still inside the caller.
        let inside = if frames.is_empty() { pc } else { pc.wrapping_sub(8) };
        let start = find_start(inside, symbol_start(inside), read);
        frames.push(Frame { pc, sp, func: start });
        let Some(start) = start else { break };
        let scan = scan_function(start, if frames.len() == 1 { pc } else { pc.wrapping_sub(4) }, read);
        let caller_sp = sp.wrapping_add(scan.frame);
        let caller_pc = match scan.save_off {
            Some(off) if !scan.restored => read(sp.wrapping_add(off as u32)),
            _ => ra_reg,
        };
        let Some(next) = caller_pc.filter(|p| *p != 0 && p % 4 == 0 && read(*p).is_some()) else {
            break;
        };
        if next == pc && caller_sp == sp {
            break;
        }
        (pc, sp, ra_reg) = (next, caller_sp, None);
    }
    frames
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_function_returns_through_the_ra_register() {
        // 0x100: addiu sp,sp,-16   0x104: addiu t0,zero,1 (stopped here)
        let mem = |a: u32| match a {
            0x100 => Some(0x27BD_FFF0),
            0x104 => Some(0x2408_0001),
            0x200 => Some(0),
            _ => None,
        };
        let frames = walk(0x104, 0xff0, 0x200, 8, &|_| None, &mut |a| mem(a));
        assert_eq!(frames[0], Frame { pc: 0x104, sp: 0xff0, func: Some(0x100) });
        assert_eq!(frames[1].pc, 0x200);
        assert_eq!(frames[1].sp, 0x1000);
    }

    #[test]
    fn a_pc_with_no_prologue_nearby_ends_the_walk() {
        let frames = walk(0x104, 0xff0, 0x200, 8, &|_| None, &mut |_| None);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].func, None);
    }
}
