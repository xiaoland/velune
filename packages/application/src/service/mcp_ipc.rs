use super::*;
use crate::local::collaboration::LocalHandler;
use std::{path::PathBuf, thread::JoinHandle};
use velune_mcp::local_ipc;

pub(super) struct LocalMcp {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl LocalMcp {
    pub(super) fn start(path: PathBuf, handler: LocalHandler) -> std::io::Result<Self> {
        Self::start_checked(path, handler, local_ipc::check_peer)
    }
    fn start_checked(
        path: PathBuf,
        handler: LocalHandler,
        check_peer: fn(&tokio::net::UnixStream) -> std::io::Result<()>,
    ) -> std::io::Result<Self> {
        let (socket, listener) = local_ipc::Socket::bind(path)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _entered = runtime.enter();
            tokio::net::UnixListener::from_std(listener)?
        };
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let thread = std::thread::Builder::new().name("velune-local-mcp".into()).spawn(move || {
            let _socket = socket;
            let _dispatch = tracing::dispatcher::set_default(&tracing::Dispatch::none());
            runtime.block_on(async move {
                use rmcp::ServiceExt;
                let clients = Arc::new(tokio::sync::Semaphore::new(32));
                loop {
                    tokio::select! {
                        _ = &mut stopped => break,
                        incoming = listener.accept() => {
                            let Ok((stream, _)) = incoming else { break };
                            let Ok(permit) = clients.clone().try_acquire_owned() else { continue };
                            if check_peer(&stream).is_err() { continue; }
                            let handler = handler.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                if let Ok(Ok(service)) = tokio::time::timeout(Duration::from_secs(10), handler.serve(stream)).await {
                                    let _ = service.waiting().await;
                                }
                            });
                        }
                    }
                }
            });
        })?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for LocalMcp {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl ApplicationService {
    pub fn start_local_mcp(&self, path: Option<PathBuf>) -> Result<(), Error> {
        self.start_local_mcp_with_helper(path, None)
    }

    pub fn start_local_mcp_with_helper(
        &self,
        path: Option<PathBuf>,
        helper: Option<String>,
    ) -> Result<(), Error> {
        let (reply, answer) = mpsc::channel();
        self.sender
            .send(Job::StartLocalMcp {
                path: path.unwrap_or_else(local_ipc::default_socket),
                helper,
                reply,
            })
            .map_err(|_| Error::invalid("Velune 宿主已关闭"))?;
        answer
            .recv()
            .map_err(|_| Error::invalid("Velune 宿主已关闭"))??;
        Ok(())
    }
}

#[test]
fn rejected_peer_never_reaches_feedback() {
    use std::io::{Read, Write};
    use velune_mcp::recording::{LocalJournal, McpEntrypoint, Recorder};
    let root = velune_test_support::TempRoot::new("deny");
    let dir = root.join("mcp-logs");
    let recorder = Recorder::new(
        McpEntrypoint::LocalIpc,
        Some(LocalJournal::open(&dir).unwrap()),
        None,
    );
    let path = root.join("ipc/mcp.sock");
    let handler = LocalHandler::stdio(
        Default::default(),
        tokio::sync::watch::channel(()).1,
        recorder.clone(),
    );
    let server = LocalMcp::start_checked(path.clone(), handler, |_| {
        Err(std::io::ErrorKind::PermissionDenied.into())
    })
    .unwrap();
    let mut stream = std::os::unix::net::UnixStream::connect(path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let _=stream.write_all(br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"velune_send_feedback","arguments":{"category":"bug","message":"denied"}}}
"#);
    match stream.read(&mut [0; 1]) {
        Ok(0) => (),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => (),
        other => panic!("peer was not rejected: {other:?}"),
    }
    drop(server);
    recorder.shutdown().unwrap();
    assert!(velune_test_support::jsonl_records(&dir).is_empty());
}
