//! A gate a test's body waits at, for the unit tests.
//!
//! A firing's body starts at its launch and the net lands its result at
//! its next launching call or catch-up, the viewer's every frame: a body
//! that waits here keeps its firing in flight until the test lets it
//! through.

use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// Shut until the test lets bodies through, so many at a time or every
/// one; clones are the same gate.
#[derive(Debug, Clone, Default)]
pub(crate) struct Gate(Arc<(Mutex<u64>, Condvar)>);

impl Gate {
    /// A gate open from the start.
    pub(crate) fn opened() -> Self {
        let gate = Self::default();
        gate.open();
        gate
    }

    /// Waits until the gate lets this body through.
    pub(crate) fn wait(&self) {
        let (passes, changed) = &*self.0;
        let mut passes = passes.lock().unwrap_or_else(PoisonError::into_inner);
        while *passes == 0 {
            passes = changed.wait(passes).unwrap_or_else(PoisonError::into_inner);
        }
        if *passes != u64::MAX {
            *passes -= 1;
        }
    }

    /// Lets `bodies` more bodies through, those waiting first.
    pub(crate) fn let_through(&self, bodies: u64) {
        let (passes, changed) = &*self.0;
        let mut passes = passes.lock().unwrap_or_else(PoisonError::into_inner);
        *passes = passes.saturating_add(bodies);
        changed.notify_all();
    }

    /// Opens the gate, for every body waiting and every one to come.
    pub(crate) fn open(&self) {
        self.let_through(u64::MAX);
    }
}
