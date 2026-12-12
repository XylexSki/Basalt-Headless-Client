//! The shared multi-threaded Tokio runtime used for networking, auth,
//! macros and console commands. Each bot additionally runs its own
//! single-threaded runtime (Azalea's ECS loop requires a `LocalSet`).

use std::sync::OnceLock;

use tokio::runtime::{Handle, Runtime};

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

pub fn init() {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("basalt-worker")
            .enable_all()
            .build()
            .expect("failed to start the async runtime")
    });
}

pub fn handle() -> Handle {
    init();
    RUNTIME.get().expect("runtime initialized").handle().clone()
}

/// Run a future to completion from synchronous code that is *not* inside
/// the runtime (e.g. script threads).
pub fn block_on<F: Future>(fut: F) -> F::Output {
    handle().block_on(fut)
}

/// Spawn a future on the shared runtime.
pub fn spawn<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    handle().spawn(fut)
}
