//! Handlers, and how they are put on their routes.

use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use dcd_auth::Principal;

use crate::answer::{Answer, Error};
use crate::call::Call;
use crate::route::Level;

/// An `async fn(&State, Caller, &mut Call) -> Result<Answer, Error>`, where the
/// caller is what the [`Level`] of the route says.
pub trait Handler<'a, S: 'a, L: Level>: Send + Sync + 'static {
    type Answer: Future<Output = Result<Answer, Error>> + Send + 'a;

    fn call(&self, state: &'a S, caller: L::Caller<'a>, call: &'a mut Call) -> Self::Answer;
}

impl<'a, S, L, F, A> Handler<'a, S, L> for F
where
    S: 'a,
    L: Level,
    F: Fn(&'a S, L::Caller<'a>, &'a mut Call) -> A + Send + Sync + 'static,
    A: Future<Output = Result<Answer, Error>> + Send + 'a,
{
    type Answer = A;

    fn call(&self, state: &'a S, caller: L::Caller<'a>, call: &'a mut Call) -> A {
        self(state, caller, call)
    }
}

type Answering<'a> = Pin<Box<dyn Future<Output = Result<Answer, Error>> + Send + 'a>>;

/// A handler of any kind, with its state.
pub(crate) trait Endpoint: Send + Sync {
    /// `None` when the caller is not one the route is for.
    fn answer<'a>(
        &'a self,
        caller: Option<&'a Principal>,
        call: &'a mut Call,
    ) -> Option<Answering<'a>>;
}

pub(crate) struct Attached<S, L, H> {
    pub state: Arc<S>,
    pub handler: H,
    pub level: PhantomData<fn() -> L>,
}

impl<S, L, H> Endpoint for Attached<S, L, H>
where
    S: Send + Sync + 'static,
    L: Level,
    H: for<'a> Handler<'a, S, L>,
{
    fn answer<'a>(
        &'a self,
        caller: Option<&'a Principal>,
        call: &'a mut Call,
    ) -> Option<Answering<'a>> {
        let caller = L::admit(caller)?;
        Some(Box::pin(self.handler.call(&self.state, caller, call)))
    }
}

/// A future whose panic is its own: it ends as [`None`].
pub(crate) struct Caught<'a>(pub Answering<'a>);

impl Future for Caught<'_> {
    type Output = Option<Result<Answer, Error>>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        // It is not looked at again after a panic
        match catch_unwind(AssertUnwindSafe(|| self.0.as_mut().poll(context))) {
            Ok(Poll::Ready(answer)) => Poll::Ready(Some(answer)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(_) => Poll::Ready(None),
        }
    }
}
