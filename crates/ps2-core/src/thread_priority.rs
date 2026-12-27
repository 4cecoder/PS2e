//! Asks the system to run a thread on a fast core.

/// Mark the calling thread as one the user is waiting for. On Apple silicon
/// this keeps it on the performance cores while other programs are busy.
/// Does nothing elsewhere.
pub fn raise() {
    #[cfg(all(target_vendor = "apple", feature = "threads"))]
    // SAFETY: changes only the calling thread's own scheduling class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}
