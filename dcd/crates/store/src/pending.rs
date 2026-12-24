use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use crate::Error;

/// Something a thread of the store is working on: a future, or something to
/// [`wait`](Pending::wait) for. Dropping it does not stop a write; a read that
/// nobody waits for any more is left out if it has not begun.
#[must_use = "a failed write is only reported here"]
pub struct Pending<T>(Arc<Slot<T>>);

/// The side that has to answer. When it is dropped without an answer, the
/// answer is [`Error::Closed`], so nobody waits forever.
pub(crate) struct Promise<T>(Arc<Slot<T>>);

struct Slot<T> {
    state: Mutex<State<T>>,
    answered: Condvar,
}

struct State<T> {
    answer: Option<Result<T, Error>>,
    waker: Option<Waker>,
    done: bool,
}

pub(crate) fn pending<T>() -> (Promise<T>, Pending<T>) {
    let slot = Arc::new(Slot {
        state: Mutex::new(State {
            answer: None,
            waker: None,
            done: false,
        }),
        answered: Condvar::new(),
    });
    (Promise(slot.clone()), Pending(slot))
}

impl<T> Slot<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn answer(&self, answer: Result<T, Error>) {
        let mut state = self.lock();
        if state.done {
            return;
        }
        state.done = true;
        state.answer = Some(answer);
        let waker = state.waker.take();
        drop(state);
        self.answered.notify_all();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Promise<T> {
    pub(crate) fn keep(self, answer: Result<T, Error>) {
        self.0.answer(answer);
    }

    pub(crate) fn is_unwanted(&self) -> bool {
        Arc::strong_count(&self.0) == 1
    }
}

impl<T> Drop for Promise<T> {
    fn drop(&mut self) {
        self.0.answer(Err(Error::Closed));
    }
}

impl<T> Pending<T> {
    /// Blocks the thread until the answer is there. Not for a thread that runs
    /// async code: it would stand still with everything else on it.
    pub fn wait(self) -> Result<T, Error> {
        let mut state = self.0.lock();
        loop {
            if let Some(answer) = state.answer.take() {
                return answer;
            }
            state = self
                .0
                .answered
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl<T> Future for Pending<T> {
    type Output = Result<T, Error>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.0.lock();
        if let Some(answer) = state.answer.take() {
            return Poll::Ready(answer);
        }
        assert!(!state.done, "polled again after the answer");
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl<T> fmt::Debug for Pending<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pending")
    }
}
