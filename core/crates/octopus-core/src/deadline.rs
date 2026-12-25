//! How long a timed activity call has left (D39), for a host that can stop
//! the call itself when its time is up: Python cancels a coroutine. The core
//! sets it on the thread that runs a step with `timeout_seconds`, for that
//! call only; a host reads it from inside the call, on the same thread.

use std::cell::Cell;
use std::time::{Duration, Instant};

thread_local! {
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// The time the activity call running on this thread has left, or `None`
/// when its step has no `timeout_seconds` (or no call is running here).
pub fn activity_time_left() -> Option<Duration> {
    DEADLINE
        .with(|d| d.get())
        .map(|at| at.saturating_duration_since(Instant::now()))
}

/// Runs `f` with `deadline` as this thread's activity deadline, then puts
/// back the one before, even if `f` panics.
pub(crate) fn within<T>(deadline: Instant, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DEADLINE.with(|d| d.set(self.0));
        }
    }
    let _restore = Restore(DEADLINE.with(|d| d.replace(Some(deadline))));
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deadline_is_set_for_the_call_only() {
        assert_eq!(activity_time_left(), None);
        let left = within(Instant::now() + Duration::from_secs(5), || {
            activity_time_left().unwrap()
        });
        assert!(left > Duration::from_secs(4) && left <= Duration::from_secs(5));
        assert_eq!(activity_time_left(), None);
    }
}
