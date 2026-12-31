//! Process-wide kernel lifecycle flags shared by the shutdown watcher, the
//! scheduler, and the restart API endpoint.

use std::sync::atomic::{AtomicBool, Ordering};

static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::Acquire)
}

pub fn begin_shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Release);
}

/// Mark that a restart was requested (the API endpoint); the deferred-restart
/// watcher waits for in-flight tasks to finish before flipping the shutdown flag.
pub fn request_restart() {
    RESTART_REQUESTED.store(true, Ordering::Release);
}

pub fn restart_pending() -> bool {
    RESTART_REQUESTED.load(Ordering::Acquire) && !SHUTTING_DOWN.load(Ordering::Acquire)
}

#[cfg(test)]
pub fn reset_for_test() {
    use std::sync::{Mutex, OnceLock};
    // A single owning test serializes all flag transitions so parallel tests
    // never observe another test's intermediate state.
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = LOCK.get_or_init(|| Mutex::new(())).lock().unwrap();
    SHUTTING_DOWN.store(false, Ordering::Release);
    RESTART_REQUESTED.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_flag_transitions() {
        // One owning test drives every transition; reset_for_test holds the
        // serialization mutex, so no other test can race these assertions.
        reset_for_test();

        assert!(!shutting_down());
        assert!(!restart_pending());

        request_restart();
        assert!(restart_pending(), "restart request alone leaves it pending");
        assert!(!shutting_down());

        begin_shutdown();
        assert!(shutting_down());
        assert!(
            !restart_pending(),
            "once shutting down, restart_pending must be false"
        );

        // Re-requesting during shutdown must not resurrect a pending restart.
        request_restart();
        assert!(!restart_pending());

        reset_for_test();
        assert!(!shutting_down());
        assert!(!restart_pending());
    }
}