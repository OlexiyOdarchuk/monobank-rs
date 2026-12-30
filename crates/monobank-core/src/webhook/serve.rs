//! What the ready routers of the API crates (axum, actix-web) share: running a
//! delivery so that neither a client that hangs up nor a panic cuts it short. Hidden:
//! glue between our crates, not API.

use std::future::Future;
use std::pin::Pin;

use super::WebhookError;
use super::deliveries::{Deliveries, Origin};

type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// The handler [`run_detached`] gives the receiver: the user's handler, run in a task
/// of its own.
#[doc(hidden)]
pub type DetachedHandler<T> = Box<
    dyn FnOnce(T) -> Pin<Box<dyn Future<Output = Result<(), BoxError>> + Send>> + Send + 'static,
>;

/// Runs `run` (a receiver's `handle`) in a task of its own, with `handler` wrapped so
/// that it too runs in a task of its own.
///
/// The outer task: a framework drops the request's future when the client hangs up,
/// and the delivery must not stop halfway, between its claim and its confirm or
/// release. The inner task, from the call that makes the handler's future: a panic
/// there or while it runs comes back as a `JoinError`, a handler error, so the
/// receiver releases the claim by its token as for any failure.
///
/// `run` also gets the delivery's [`Origin`]: it counts as running in `deliveries` from
/// here to its end, and it knows when the request is over.
///
/// `Ok` is what `run` returned. `Err` is a panic outside the handler (in a deduper,
/// say), already made a [`WebhookError::Handler`]: the router reports it, and the
/// claim runs out with its lease.
///
/// # Errors
/// A panic in `run` outside the handler, as [`WebhookError::Handler`].
#[doc(hidden)]
pub async fn run_detached<T, F, Fut, E, R, RFut>(
    deliveries: &Deliveries,
    handler: F,
    run: R,
) -> Result<Result<(), WebhookError>, WebhookError>
where
    T: Send + 'static,
    F: FnOnce(T) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), E>> + Send + 'static,
    E: Into<BoxError> + Send + 'static,
    R: FnOnce(DetachedHandler<T>, Origin) -> RFut,
    RFut: Future<Output = Result<(), WebhookError>> + Send + 'static,
{
    let handler: DetachedHandler<T> = Box::new(move |event| {
        Box::pin(async move {
            match tokio::spawn(async move { handler(event).await }).await {
                Ok(result) => result.map_err(Into::into),
                Err(join_error) => Err(BoxError::from(join_error)),
            }
        })
    });
    let (request, origin) = deliveries.detached();
    let outcome = tokio::spawn(run(handler, origin)).await;
    // Until here, and dropped earlier with this future: the request is alive.
    drop(request);
    outcome.map_err(WebhookError::handler)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use std::time::Duration;

    use super::super::{DEFAULT_LEASE, MemoryDeduper};
    use super::*;

    fn deliveries() -> Deliveries {
        Deliveries::new(Arc::new(MemoryDeduper::new()), DEFAULT_LEASE, "test", None)
    }

    /// A stand-in for a receiver's `handle`: runs the handler on `event`, answers 500
    /// on its error, as `handle_with` does.
    async fn handle(handler: DetachedHandler<u32>, event: u32) -> Result<(), WebhookError> {
        handler(event).await.map_err(WebhookError::Handler)
    }

    #[tokio::test]
    async fn the_handlers_result_comes_back() {
        let ok = run_detached(
            &deliveries(),
            |event: u32| async move {
                assert_eq!(event, 7);
                Ok::<_, std::convert::Infallible>(())
            },
            |handler, _| handle(handler, 7),
        )
        .await;
        assert!(matches!(ok, Ok(Ok(()))));

        let failed = run_detached(
            &deliveries(),
            |_: u32| async { Err("failed") },
            |handler, _| handle(handler, 1),
        )
        .await;
        assert!(matches!(failed, Ok(Err(WebhookError::Handler(_)))));
    }

    #[allow(clippy::panic, reason = "the panic is what the test is about")]
    async fn panics_while_running(_: u32) -> Result<(), &'static str> {
        panic!("while it runs")
    }

    #[allow(clippy::panic, reason = "the panic is what the test is about")]
    async fn panics_in_the_deduper<H>(_handler: H, _: Origin) -> Result<(), WebhookError> {
        panic!("in the deduper")
    }

    #[tokio::test]
    async fn a_panic_in_the_handler_is_a_handler_error_inside() {
        #[allow(clippy::panic, reason = "the panic is what this test is about")]
        let while_running = run_detached(
            &deliveries(),
            panics_while_running,
            |handler, _| async move {
                let result: Result<(), BoxError> = handler(1).await;
                // The receiver sees an error it can release the claim on.
                assert!(result.is_err());
                result.map_err(WebhookError::Handler)
            },
        )
        .await;
        assert!(matches!(while_running, Ok(Err(WebhookError::Handler(_)))));

        #[allow(clippy::panic, reason = "the panic is what this test is about")]
        let before_the_future = run_detached(
            &deliveries(),
            |_: u32| -> std::future::Ready<Result<(), &'static str>> {
                panic!("before it returns a future")
            },
            |handler, _| handle(handler, 1),
        )
        .await;
        assert!(matches!(
            before_the_future,
            Ok(Err(WebhookError::Handler(_)))
        ));
    }

    #[tokio::test]
    async fn a_panic_outside_the_handler_is_the_outer_error() {
        #[allow(clippy::panic, reason = "the panic is what this test is about")]
        let outside = run_detached(
            &deliveries(),
            |_: u32| async { Ok::<_, std::convert::Infallible>(()) },
            panics_in_the_deduper,
        )
        .await;
        assert!(matches!(outside, Err(WebhookError::Handler(_))));
    }

    #[tokio::test]
    async fn the_delivery_finishes_when_its_caller_is_dropped() {
        let finished = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&finished);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
        let deliveries = deliveries();
        let request = deliveries.clone();
        let caller = tokio::spawn(async move {
            run_detached(
                &request,
                move |_: u32| async move {
                    started_tx.send(()).unwrap();
                    go_rx.await.unwrap();
                    seen.store(true, Ordering::SeqCst);
                    Ok::<_, std::convert::Infallible>(())
                },
                |handler, origin| async move {
                    let result = handle(handler, 1).await;
                    drop(origin);
                    result
                },
            )
            .await
        });
        started_rx.await.unwrap();
        // The framework drops the request's future: the delivery goes on.
        caller.abort();
        go_tx.send(()).unwrap();
        assert_eq!(deliveries.wait(Duration::from_secs(60)).await, 0);
        assert!(
            finished.load(Ordering::SeqCst),
            "the handler was stopped with its caller"
        );
    }
}
