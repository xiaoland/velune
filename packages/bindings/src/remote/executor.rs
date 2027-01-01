use super::{Arc, BindingError};

pub(crate) struct RemoteRuntime {
    runtime: Option<tokio::runtime::Runtime>,
}
impl RemoteRuntime {
    pub(crate) fn new() -> Result<Arc<Self>, BindingError> {
        Ok(Arc::new(Self {
            runtime: Some(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    // Spawned recovery and dial tasks poll the same futures.
                    .thread_stack_size(REMOTE_CALL_STACK)
                    .enable_all()
                    .build()
                    .map_err(|_| BindingError::unavailable())?,
            ),
        }))
    }
}
/// Stack for a remote call. A dial nests iroh's, QUIC's and TLS's futures,
/// and in a debug build their poll frames overflow the 512 KiB of a GCD
/// worker, the thread Swift calls from (crashed on every iPad launch whose
/// first path was a locator dial, 2026-12-09).
const REMOTE_CALL_STACK: usize = 8 * 1024 * 1024;

impl RemoteRuntime {
    /// The synchronous FFI caller waits only for a join handle. Construct and
    /// poll the potentially large future on our existing 8 MiB runtime workers.
    pub(super) fn run_owned<F>(&self, make: impl FnOnce() -> F + Send + 'static) -> F::Output
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let task = async move { Box::pin(make()).await };
        // An embedded caller already inside Tokio cannot enter Handle::block_on.
        if tokio::runtime::Handle::try_current().is_ok() {
            return self.block_on(task);
        }
        match self.handle().block_on(self.spawn(task)) {
            Ok(value) => value,
            Err(error) => std::panic::resume_unwind(error.into_panic()),
        }
    }

    /// Runs a remote future to its end for a caller on any platform thread.
    /// It shadows `Runtime::block_on`: the future is polled on a thread of
    /// known stack, never on the caller's, whose size the platform chooses.
    pub(crate) fn block_on<F>(&self, future: F) -> F::Output
    where
        F: std::future::Future + Send,
        F::Output: Send,
    {
        let runtime: &tokio::runtime::Runtime = self;
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("velune-remote-call".into())
                .stack_size(REMOTE_CALL_STACK)
                .spawn_scoped(scope, move || runtime.block_on(future))
                .map(|thread| thread.join())
        })
        .unwrap_or_else(|error| panic!("a remote call thread could not start: {error}"))
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
}

impl std::ops::Deref for RemoteRuntime {
    type Target = tokio::runtime::Runtime;
    fn deref(&self) -> &Self::Target {
        self.runtime
            .as_ref()
            .expect("runtime remains present until its final drop")
    }
}
impl Drop for RemoteRuntime {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}
