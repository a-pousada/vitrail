use std::future::Future;
use std::sync::OnceLock;
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;

pub use tokio::task::AbortHandle as SteamAbortHandle;

static STEAM_RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// Returns Vitrail's dedicated multi-thread Tokio runtime for `steamroom`, `reqwest`,
/// and `oo7` Secret Service D-Bus calls.
///
/// GPUI (`vitrail-ui`) executes on `smol` and `vitrailctl` runs synchronously, so routing
/// all Steam async operations through this runtime guarantees an active Tokio reactor.
pub fn steam_runtime() -> &'static Runtime {
    STEAM_RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("vitrail-steam")
            .enable_all()
            .build()
            .expect("failed to initialize vitrail-steam Tokio runtime")
    })
}

/// Runs a Tokio-dependent future to completion on Vitrail's Steam runtime.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    steam_runtime().block_on(fut)
}

/// Spawns a Tokio-dependent future onto Vitrail's Steam runtime.
pub fn spawn<F>(fut: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    steam_runtime().spawn(fut)
}
