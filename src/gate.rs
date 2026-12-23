//! A gate a test's transition function waits at, for the unit tests, and an
//! executor the test runs by hand.
//!
//! A firing's transition function starts at its launch and the net lands
//! its result at its next launching call or catch-up, the viewer's every
//! frame: a function that waits here keeps its firing in flight until the
//! test lets it through.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};

/// Shut until the test lets calls through, so many at a time or every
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

    /// Waits until the gate lets this call through.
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

    /// Lets `calls` more calls through, those waiting first.
    pub(crate) fn let_through(&self, calls: u64) {
        let (passes, changed) = &*self.0;
        let mut passes = passes.lock().unwrap_or_else(PoisonError::into_inner);
        *passes = passes.saturating_add(calls);
        changed.notify_all();
    }

    /// Opens the gate, for every call waiting and every one to come.
    pub(crate) fn open(&self) {
        self.let_through(u64::MAX);
    }
}

/// Shut until the test opens it, for an async function to await: its task
/// waits, pending, and is woken as the gate opens. Clones are the same
/// gate.
#[derive(Debug, Clone, Default)]
pub(crate) struct AsyncGate(Arc<Mutex<AsyncGateState>>);

/// Whether an [`AsyncGate`] is open, and the tasks waiting at it.
#[derive(Debug, Default)]
struct AsyncGateState {
    open: bool,
    waiting: Vec<Waker>,
}

impl AsyncGate {
    /// Ready once the gate is open.
    pub(crate) fn passed(&self) -> impl Future<Output = ()> + Send + 'static {
        let gate = self.clone();
        std::future::poll_fn(move |cx| {
            let mut state = gate.0.lock().unwrap_or_else(PoisonError::into_inner);
            if state.open {
                Poll::Ready(())
            } else {
                state.waiting.push(cx.waker().clone());
                Poll::Pending
            }
        })
    }

    /// Opens the gate, waking every task waiting at it.
    pub(crate) fn open(&self) {
        let waiting = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.open = true;
            std::mem::take(&mut state.waiting)
        };
        for waker in waiting {
            waker.wake();
        }
    }
}

/// The program's own executor of the calling-thread kind, as a browser's
/// event loop is: the tasks it is handed wait in a queue until the test
/// runs them, on its own thread, between frames.
#[derive(Debug, Clone, Default)]
pub(crate) struct TaskQueue(Arc<Mutex<Vec<petritype::FiringTask>>>);

impl TaskQueue {
    /// The spawner that hands this queue its tasks.
    pub(crate) fn spawner(&self) -> petritype::Spawner {
        self.spawner_unless(&Arc::default())
    }

    /// The same, refusing every task while `shut` holds.
    pub(crate) fn spawner_unless(&self, shut: &Arc<AtomicBool>) -> petritype::Spawner {
        let (tasks, shut) = (Arc::clone(&self.0), Arc::clone(shut));
        petritype::Spawner::on_calling_thread(move |task| {
            if shut.load(Ordering::SeqCst) {
                return Err(petritype::SpawnRefused {
                    reason: "the desk is shut".to_string(),
                });
            }
            tasks
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(task);
            Ok(())
        })
    }

    /// Polls every task waiting once, keeping those still pending; how
    /// many it polled.
    pub(crate) fn run(&self) -> usize {
        let tasks = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        let polled = tasks.len();
        let mut pending = Vec::new();
        for mut task in tasks {
            let mut context = Context::from_waker(Waker::noop());
            if Pin::new(&mut task).poll(&mut context).is_pending() {
                pending.push(task);
            }
        }
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(pending);
        polled
    }
}
