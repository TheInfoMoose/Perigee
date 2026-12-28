//! Panic-safe RAII terminal raw-mode and alternate-screen lifecycle guard.
//!
//! Abstracts terminal enter/leave transitions behind [`TerminalLifecycle`] so suspend/restore
//! ordering, error handling, and panic-unwind cleanup are deterministically unit-testable
//! without a real TTY.

use std::io;

use anyhow::{Context, Result};
use crossterm::cursor::{Hide, Show};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

/// Abstraction over terminal raw-mode / alternate-screen transitions so suspend/restore
/// ordering and panic/error cleanup are fully unit-testable without a real TTY.
pub trait TerminalLifecycle {
    /// Enters raw mode and the alternate screen buffer.
    fn enter(&mut self) -> Result<()>;

    /// Leaves the alternate screen buffer and restores normal terminal mode.
    fn leave(&mut self) -> Result<()>;
}

/// Real `crossterm` implementation: `enable_raw_mode` + `EnterAlternateScreen` + `Hide` cursor
/// on `enter()`; `Show` cursor + `LeaveAlternateScreen` + `disable_raw_mode` on `leave()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct CrosstermLifecycle;

impl TerminalLifecycle for CrosstermLifecycle {
    fn enter(&mut self) -> Result<()> {
        enable_raw_mode().context("failed to enable terminal raw mode")?;
        if let Err(err) = execute!(io::stdout(), EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(err).context("failed to enter alternate terminal screen");
        }
        Ok(())
    }

    fn leave(&mut self) -> Result<()> {
        let screen_res = execute!(io::stdout(), Show, LeaveAlternateScreen)
            .context("failed to leave alternate terminal screen");
        let raw_res = disable_raw_mode().context("failed to disable terminal raw mode");
        screen_res?;
        raw_res?;
        Ok(())
    }
}

/// RAII guard owning terminal mode state. Calls [`TerminalLifecycle::leave`] automatically on
/// [`Drop`] if active.
#[derive(Debug)]
pub struct TerminalModeGuard<L: TerminalLifecycle = CrosstermLifecycle> {
    lifecycle: L,
    active: bool,
}

impl<L: TerminalLifecycle> TerminalModeGuard<L> {
    /// Enters terminal mode via `lifecycle` and returns a guard that restores it on drop.
    pub fn enter(mut lifecycle: L) -> Result<Self> {
        lifecycle
            .enter()
            .context("failed to enter TUI terminal mode")?;
        Ok(Self {
            lifecycle,
            active: true,
        })
    }

    /// Returns `true` while raw mode and the alternate screen are currently active.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Suspends raw mode and alternate screen before running `f` (e.g., `wgpu` viewport),
    /// then unconditionally re-enters raw mode and alternate screen afterwards (even if `f`
    /// returns an `Err` value), preserving restoration safety on panic via RAII.
    pub fn suspend_for<T, F: FnOnce() -> T>(&mut self, f: F) -> Result<T> {
        let was_active = self.active;
        if was_active {
            self.active = false;
            self.lifecycle
                .leave()
                .context("failed to suspend TUI terminal mode")?;
        }

        let output = f();

        if was_active {
            self.lifecycle
                .enter()
                .context("failed to re-enter TUI terminal mode after suspend")?;
            self.active = true;
        }

        Ok(output)
    }

    /// Explicitly restores normal terminal mode. Idempotent when already restored.
    pub fn restore(&mut self) -> Result<()> {
        if self.active {
            self.active = false;
            self.lifecycle
                .leave()
                .context("failed to restore TUI terminal mode")?;
        }
        Ok(())
    }
}

impl<L: TerminalLifecycle> Drop for TerminalModeGuard<L> {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = self.lifecycle.leave();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;

    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum LifecycleEvent {
        Enter,
        Leave,
    }

    #[derive(Clone, Default)]
    struct RecordingLifecycle {
        events: Rc<RefCell<Vec<LifecycleEvent>>>,
    }

    impl RecordingLifecycle {
        fn events(&self) -> Vec<LifecycleEvent> {
            self.events.borrow().clone()
        }
    }

    impl TerminalLifecycle for RecordingLifecycle {
        fn enter(&mut self) -> Result<()> {
            self.events.borrow_mut().push(LifecycleEvent::Enter);
            Ok(())
        }

        fn leave(&mut self) -> Result<()> {
            self.events.borrow_mut().push(LifecycleEvent::Leave);
            Ok(())
        }
    }

    #[test]
    fn test_terminal_mode_guard_suspend_restore_and_drop_idempotence() {
        // Cycle 1: Ok closure -> exact [Enter, Leave, Enter, Leave] across enter, suspend_for,
        // double restore, and Drop.
        let ok_recorder = RecordingLifecycle::default();
        {
            let mut guard = TerminalModeGuard::enter(ok_recorder.clone()).expect("enter succeeds");
            assert!(guard.is_active());

            let value: Result<u32, &'static str> = guard
                .suspend_for(|| Ok(42))
                .expect("suspend_for Ok closure");
            assert_eq!(value, Ok(42));
            assert!(guard.is_active());

            guard.restore().expect("first restore succeeds");
            assert!(!guard.is_active());
            guard.restore().expect("second restore is idempotent");
            assert!(!guard.is_active());
        }
        assert_eq!(
            ok_recorder.events(),
            vec![
                LifecycleEvent::Enter,
                LifecycleEvent::Leave,
                LifecycleEvent::Enter,
                LifecycleEvent::Leave,
            ]
        );

        // Cycle 2: Err closure still re-enters cleanly, then Drop restores once.
        let err_recorder = RecordingLifecycle::default();
        {
            let mut guard = TerminalModeGuard::enter(err_recorder.clone()).expect("enter succeeds");
            let value: Result<u32, &'static str> = guard
                .suspend_for(|| Err("session failed"))
                .expect("suspend_for Err closure still re-enters");
            assert_eq!(value, Err("session failed"));
            assert!(guard.is_active());
        }
        assert_eq!(
            err_recorder.events(),
            vec![
                LifecycleEvent::Enter,
                LifecycleEvent::Leave,
                LifecycleEvent::Enter,
                LifecycleEvent::Leave,
            ]
        );

        // Cycle 3: Panicking closure inside suspend_for leaves Leave as final event without
        // double-leave during stack unwind.
        let panic_recorder = RecordingLifecycle::default();
        let panic_res = catch_unwind(AssertUnwindSafe(|| {
            let mut guard =
                TerminalModeGuard::enter(panic_recorder.clone()).expect("enter succeeds");
            let _ = guard.suspend_for(|| -> () {
                panic!("simulated viewport panic");
            });
        }));
        assert!(panic_res.is_err());
        assert_eq!(
            panic_recorder.events(),
            vec![LifecycleEvent::Enter, LifecycleEvent::Leave]
        );
    }
}
