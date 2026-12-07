//! Bounded admission with asynchronous backpressure. Waiting HTTP tasks keep
//! their connection slot, but do not occupy a KS thread or retry a request.
use std::sync::Arc;
use std::{future::Future, pin::Pin, task::{Context, Poll, Waker}};
use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore};

pub(crate) async fn acquire(
    common: &Arc<Semaphore>,
    reserve: Option<&Arc<Semaphore>>,
) -> Result<OwnedSemaphorePermit, AcquireError> {
    if let Some(reserve) = reserve {
        // Prefer the common queue when both are available. A protected slot
        // still lets Word/UI enter while heavy work fills the common queue.
        // Dropping either future removes its waiter and releases any permit.
        tokio::select! {
            biased;
            permit = common.clone().acquire_owned() => permit,
            permit = reserve.clone().acquire_owned() => permit,
        }
    } else {
        common.clone().acquire_owned().await
    }
}

/// The owner polls At jobs without blocking its KS/Word thread. Retain the
/// semaphore waiter between ticks so HTTP backpressure cannot starve At work.
#[derive(Default)]
pub(crate) struct Ticket {
    pending: Option<Pin<Box<dyn Future<Output = Result<OwnedSemaphorePermit, AcquireError>> + Send>>>,
}
impl Ticket {
    pub(crate) fn poll(&mut self, queue: &Arc<Semaphore>) -> Poll<Result<OwnedSemaphorePermit, AcquireError>> {
        let pending = self.pending.get_or_insert_with(|| Box::pin(queue.clone().acquire_owned()));
        let result = pending.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        if result.is_ready() { self.pending = None; }
        result
    }
    pub(crate) fn cancel(&mut self) { self.pending = None; }
}
