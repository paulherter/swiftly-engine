//! Where the model test ([`crate::model`]) plays a power cut or a full disk. Outside the unit tests
//! of this crate both functions do nothing.

/// Called before every write that needs room on the disk.
///
/// # Errors
/// Only in the model test: the disk is full.
#[cfg(not(test))]
#[inline]
#[allow(clippy::unnecessary_wraps)]
pub(crate) fn room() -> std::io::Result<()> {
    Ok(())
}

/// Called after every change of the disk.
#[cfg(not(test))]
#[inline]
pub(crate) fn step() {}

/// Another program may use the folder between a look at it and the next step.
#[cfg(not(test))]
#[inline]
pub(crate) fn between() {}

/// Called when people are told something instead of a server being started.
#[cfg(not(test))]
#[inline]
pub(crate) fn said(_: &str) {}

#[cfg(test)]
pub(crate) use play::{between, room, said, step};

#[cfg(test)]
pub(crate) mod play {
    use std::cell::{Cell, RefCell};

    /// What the unwinding carries when the power goes.
    pub(crate) struct Cut;

    thread_local! {
        /// The power goes after so many more steps.
        pub(crate) static LEFT: Cell<Option<u32>> = const { Cell::new(None) };
        pub(crate) static FULL: Cell<bool> = const { Cell::new(false) };
        /// What the launcher told people instead of starting a server.
        pub(crate) static SAID: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        /// What another program does in the middle of a start, once.
        pub(crate) static MEDDLE: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    pub(crate) fn room() -> std::io::Result<()> {
        if FULL.get() {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        Ok(())
    }

    pub(crate) fn said(text: &str) {
        SAID.with_borrow_mut(|s| s.push(text.to_owned()));
    }

    pub(crate) fn between() {
        if let Some(f) = MEDDLE.take() {
            f();
        }
    }

    pub(crate) fn step() {
        match LEFT.get() {
            Some(0) => {
                LEFT.set(None);
                std::panic::resume_unwind(Box::new(Cut));
            }
            Some(n) => LEFT.set(Some(n - 1)),
            None => {}
        }
    }
}
