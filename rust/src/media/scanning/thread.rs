//! The thread request-time scans run on (#245).
//!
//! Writing a scanned song polls a deep chain of large futures, and a debug build gives each poll a
//! frame about the size of the future it awaits. Before #245 a song's write took over 1.2 MB of
//! stack in a debug build, and a request's middleware about 0.85 MB more, past the 2 MB that
//! Tokio's worker and blocking threads and cargo test's threads get. The scanner now boxes its
//! large futures (a directory scan fits in 1 MB, not in 512 KB), and [`run`] gives the scan a thread
//! of its own with
//! [`STACK_SIZE`] of stack, in the caller's context and audited request, so it doesn't depend on what polls it or on
//! `RUST_MIN_STACK`. Every scan started while handling a request or job goes through it: the media
//! path setting, and uploads, presigned upload completion and kept duplicates when they move to
//! Rust (`SongService::scan_and_store`).

use std::future::Future;

use laravel::context::Context;
use tracing::Instrument;

use crate::models::writes::AuditedRequest;

/// The stack a scan thread gets: a few times what a debug build needs.
pub const STACK_SIZE: usize = 8 * 1024 * 1024;

/// Runs the future `scan` makes on a thread of its own with [`STACK_SIZE`] of stack, in the
/// caller's context (its application, database transaction, audited request and tracing span), and waits for it
/// without blocking the caller's thread. The future is made on that thread, so its size never
/// lands on the caller's stack. A panic in the scan resumes in the caller.
///
/// # Errors
///
/// Returns the scan's error, or fails when the thread can't be started.
///
/// # Panics
///
/// Panics outside an application context or a Tokio runtime.
pub async fn run<F, Fut, T>(scan: F) -> laravel::Result<T>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = laravel::Result<T>>,
    T: Send + 'static,
{
    let context = Context::current().expect("a scan runs in an application context");
    let runtime = tokio::runtime::Handle::current();
    let span = tracing::Span::current();
    let audited = AuditedRequest::current();

    let thread = std::thread::Builder::new()
        .name("koel-scan".to_owned())
        .stack_size(STACK_SIZE)
        .spawn(move || {
            runtime.block_on(
                context
                    .scope(async move {
                        let scan = scan();
                        match audited {
                            Some(audited) => audited.scope(scan).await,
                            None => scan.await,
                        }
                    })
                    .instrument(span),
            )
        })?;

    // The caller's thread keeps driving the runtime (on a current-thread runtime, the scan's I/O
    // needs it to) while a blocking thread waits for the scan thread to end.
    match laravel::task::spawn_blocking(move || thread.join()).await {
        Ok(Ok(result)) => result,
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(error) => Err(laravel::Error::msg(error.to_string())),
    }
}
