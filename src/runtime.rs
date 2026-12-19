//! Shared background Tokio runtime.
//!
//! The latency-sensitive input path (evdev / Win32 hook -> grid engine -> uinput / SendInput)
//! stays fully synchronous on its own threads. Async work (LAN Remote axum server, zbus D-Bus
//! connections, signal handling) runs on this small multi-threaded runtime, which is created
//! lazily on first use and lives for the whole process.

use std::future::Future;
use std::sync::OnceLock;
use tokio::runtime::Runtime;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

pub fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("uzimouse-rt")
            .enable_all()
            .build()
            .expect("failed to build Tokio runtime")
    })
}

/// Runs a future to completion from synchronous (non-runtime) code.
///
/// Must not be called from inside a Tokio worker thread.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    runtime().block_on(fut)
}
