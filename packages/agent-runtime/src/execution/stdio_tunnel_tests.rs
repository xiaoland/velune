use super::*;
use crate::execution::{EnvironmentToHostLoopback, ExecutionTarget, LoopbackTunnel};
use std::{
    fs,
    io::{BufRead, Cursor},
    net::{Ipv4Addr, TcpListener},
    process::Stdio,
    time::Instant,
};
use velune_test_support::{TempRoot, cloudflare};

const IO_TIMEOUT: Duration = Duration::from_secs(10);
const PAYLOAD_SIZE: usize = 384 * 1024 + 23;

fn python_cage(root: &TempRoot) -> LocalCageTarget {
    LocalCageTarget {
        binary: root.executable(
            "cage",
            r#"#!/bin/sh
set -eu
[ "$1" = run ] && [ "$2" = --workdir ] && [ "$3" = / ] || exit 64
shift 3
[ "$#" = 4 ] && [ "$1" = python3 ] && [ "$2" = -u ] && [ "$3" = -c ] || exit 65
printf '%s\n' "$$" > "${0%/*}/pid"
printf 'Cage startup message\n'
exec "$@"
"#,
        ),
    }
}

fn connect(port: u16) -> TcpStream {
    configure(
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), IO_TIMEOUT)
            .unwrap(),
    )
}

fn configure(stream: TcpStream) -> TcpStream {
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    stream
}

fn accept(listener: &TcpListener) -> TcpStream {
    let deadline = Instant::now() + IO_TIMEOUT;
    loop {
        match listener.accept() {
            Ok((stream, _)) => return configure(stream),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "bridge did not dial host");
                thread::sleep(PIPE_POLL);
            }
            Err(error) => panic!("fixture accept failed: {error}"),
        }
    }
}

fn guest_port(tunnel: &LoopbackTunnel) -> u16 {
    let endpoint = url::Url::parse(tunnel.endpoint()).unwrap();
    assert_eq!(endpoint.path(), "/stream");
    endpoint.port().unwrap()
}

fn read_header(reader: &mut impl BufRead) -> String {
    let mut header = String::new();
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        header.push_str(&line);
        if line == "\r\n" {
            return header;
        }
    }
}

fn patterned_payload() -> Vec<u8> {
    (0..PAYLOAD_SIZE).map(|index| (index % 251) as u8).collect()
}

#[test]
fn local_cage_bridge_streams_concurrent_authenticated_http_and_preserves_half_close() {
    let root = TempRoot::new("cage-loopback");
    let target = ExecutionTarget::ClaudeCageLocal(python_cage(&root));
    assert_bridge_http(&target);
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    let status = velune_process::command("ps")
        .args(["-p", pid.trim(), "-o", "stat="])
        .output()
        .unwrap();
    assert!(status.stdout.is_empty(), "bridge child remained after Drop");
}

fn cloudflare_target(worker: &cloudflare::Worker) -> ExecutionTarget {
    ExecutionTarget::CloudflareSandbox(
        CloudflareSandboxTarget::new(worker.endpoint.clone(), cloudflare::SANDBOX.into())
            .with_auth_token(Some(cloudflare::TOKEN.into())),
    )
}

#[test]
fn cloudflare_bridge_streams_concurrent_authenticated_http_and_preserves_half_close() {
    let worker = cloudflare::Worker::bridge();
    assert_bridge_http(&cloudflare_target(&worker));
    worker.finish();
}

#[test]
fn cloudflare_bridge_drop_stops_stream_without_waiting_for_exit_frame() {
    let worker = cloudflare::Worker::bridge_without_exit_frame();
    let tunnel =
        LoopbackTunnel::open(&cloudflare_target(&worker), "http://127.0.0.1:8765/stream").unwrap();
    let port = guest_port(&tunnel);
    drop(tunnel);
    worker.finish();
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
}

#[test]
fn cloudflare_health_honors_reported_stdio_capability_and_stream_404_is_clean() {
    for interactive_stdio in [None, Some(false)] {
        let worker = cloudflare::Worker::legacy(interactive_stdio);
        let target = cloudflare_target(&worker);
        assert_eq!(
            target.capabilities().environment_to_host_loopback,
            EnvironmentToHostLoopback::ReverseTunnel
        );
        let health = target.probe_environment(None, &ProbeBudget::new(IO_TIMEOUT));
        assert_eq!(
            health.connection,
            crate::execution::RuntimeHealthCheck::Available
        );
        assert_eq!(
            health.capabilities.interactive_stdio,
            interactive_stdio.unwrap_or(true)
        );
        assert_eq!(
            health.capabilities.environment_to_host_loopback,
            if interactive_stdio == Some(false) {
                EnvironmentToHostLoopback::Unsupported
            } else {
                EnvironmentToHostLoopback::ReverseTunnel
            }
        );
        let error = LoopbackTunnel::open(&target, "http://127.0.0.1:8765/stream")
            .err()
            .expect("legacy stream must return an error");
        assert_eq!(error.code(), "transport");
        worker.finish();
    }
}

fn assert_bridge_http(target: &ExecutionTarget) {
    assert_eq!(
        target.capabilities().environment_to_host_loopback,
        EnvironmentToHostLoopback::ReverseTunnel
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/stream", listener.local_addr().unwrap());
    let tunnel = LoopbackTunnel::open(target, &endpoint).unwrap();
    let port = guest_port(&tunnel);
    assert_ne!(tunnel.endpoint(), endpoint);

    let mut get = connect(port);
    let mut post = connect(port);
    let (release_last_chunk, finish_stream) = mpsc::sync_channel(1);
    let fixture_listener = listener.try_clone().unwrap();
    thread::scope(|scope| {
        let server = scope.spawn(move || {
            let finish_stream = Mutex::new(finish_stream);
            thread::scope(|scope| {
                for _ in 0..2 {
                    let stream = accept(&fixture_listener);
                    let finish_stream = &finish_stream;
                    scope.spawn(move || {
                        let mut reader = BufReader::new(stream);
                        let header = read_header(&mut reader);
                        assert!(header.contains("Authorization: Bearer synthetic-bridge-test\r\n"));
                        if header.starts_with("GET /stream HTTP/1.1\r\n") {
                            let stream = reader.get_mut();
                            stream
                                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/event-stream\r\n\r\nd\r\ndata: first\n\n\r\n")
                                .unwrap();
                            stream.flush().unwrap();
                            finish_stream.lock().unwrap().recv_timeout(IO_TIMEOUT).unwrap();
                            stream
                                .write_all(b"d\r\ndata: final\n\n\r\n0\r\n\r\n")
                                .unwrap();
                        } else {
                            assert!(header.starts_with("POST /stream HTTP/1.1\r\n"));
                            assert!(header.contains(&format!("Content-Length: {PAYLOAD_SIZE}\r\n")));
                            let mut data = vec![0; PAYLOAD_SIZE];
                            reader.read_exact(&mut data).unwrap();
                            assert!(data == patterned_payload(), "upload bytes changed");
                            assert_eq!(reader.read(&mut [0]).unwrap(), 0);
                            data.reverse();
                            write!(
                                reader.get_mut(),
                                "HTTP/1.1 200 OK\r\nContent-Length: {PAYLOAD_SIZE}\r\n\r\n"
                            )
                            .unwrap();
                            reader.get_mut().write_all(&data).unwrap();
                        }
                    });
                }
            });
        });
        let upload = scope.spawn(move || {
            write!(
                post,
                "POST /stream HTTP/1.1\r\nHost: guest\r\nAuthorization: Bearer synthetic-bridge-test\r\nContent-Length: {PAYLOAD_SIZE}\r\n\r\n",
            )
            .unwrap();
            post.write_all(&patterned_payload()).unwrap();
            post.shutdown(Shutdown::Write).unwrap();
            let mut reply = BufReader::new(post);
            assert!(read_header(&mut reply).starts_with("HTTP/1.1 200 OK\r\n"));
            let mut body = Vec::new();
            reply.read_to_end(&mut body).unwrap();
            assert_eq!(body.len(), PAYLOAD_SIZE);
            assert!(
                body.into_iter().eq(patterned_payload().into_iter().rev()),
                "response bytes changed"
            );
        });
        get.write_all(b"GET /stream HTTP/1.1\r\nHost: guest\r\nAuthorization: Bearer synthetic-bridge-test\r\n\r\n")
            .unwrap();
        let mut stream = BufReader::new(get);
        assert!(read_header(&mut stream).contains("Content-Type: text/event-stream\r\n"));
        let first = b"d\r\ndata: first\n\n\r\n";
        let mut chunk = [0; 18];
        stream.read_exact(&mut chunk[..first.len()]).unwrap();
        assert!(&chunk[..first.len()] == first);
        upload.join().unwrap();
        release_last_chunk.send(()).unwrap();
        let mut tail = Vec::new();
        stream.read_to_end(&mut tail).unwrap();
        assert!(tail == b"d\r\ndata: final\n\n\r\n0\r\n\r\n");
        server.join().unwrap();
    });

    let mut guest = connect(port);
    let mut host = accept(&listener);
    drop(tunnel);
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    for idle in [&mut guest, &mut host] {
        match idle.read(&mut [0]) {
            Ok(0) => {}
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
            _ => panic!("connection remained open after Drop"),
        }
    }
}

#[test]
fn guest_bridge_exits_successfully_on_eof_and_signals() {
    let root = TempRoot::new("cage-loopback-eof");
    let cage = python_cage(&root);
    for signal in [None, Some(libc::SIGTERM), Some(libc::SIGINT)] {
        let PreparedCommand {
            mut command,
            input_prefix,
        } = cage.python_helper(BRIDGE_FILE, BRIDGE, &["-u"]).unwrap();
        let mut child = ProcessTree::spawn(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )
        .unwrap();
        let mut stdin = child.take_stdin().unwrap();
        stdin.write_all(&input_prefix).unwrap();
        let mut stdout = child.take_stdout().unwrap();
        let port = read_ready(&mut stdout).unwrap();
        let _socket = connect(port);
        if let Some(signal) = signal {
            let pid: libc::pid_t = fs::read_to_string(root.join("pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
        } else {
            drop(stdin);
        }
        let deadline = Instant::now() + IO_TIMEOUT;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(Instant::now() < deadline, "bridge did not exit");
            thread::sleep(PIPE_POLL);
        }
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    }
}

#[test]
fn startup_reports_only_bounded_safe_diagnostics() {
    let root = TempRoot::new("cage-loopback-failure");
    let target = ExecutionTarget::ClaudeCageLocal(LocalCageTarget {
        binary: root.executable(
            "cage",
            r#"#!/bin/sh
printf 'VELUNE_LOOPBACK_READY 0\n'
printf 'VELUNE_LOOPBACK_ERROR socket_or_pipe\nAuthorization: Bearer synthetic-not-for-errors\nraw http body sentinel\n' >&2
exit 42
"#,
        ),
    });
    let error = LoopbackTunnel::open(&target, "http://127.0.0.1:8765/stream")
        .err()
        .expect("invalid readiness must fail");
    let detail = error.to_string();
    assert!(detail.contains("监听端口无效"));
    assert!(detail.contains("客机无法监听回环或设置管道"));
    assert!(!detail.contains("synthetic-not-for-errors"));
    assert!(!detail.contains("raw http body sentinel"));
    assert!(!detail.contains("Authorization"));
    let captured = Mutex::new(Vec::new());
    capture_stderr(Cursor::new(vec![b'x'; 2 * STDERR_LIMIT]), &captured);
    assert_eq!(captured.into_inner().unwrap().len(), STDERR_LIMIT);
}

#[test]
fn readiness_keeps_frame_bytes_and_protocol_rejects_an_open_destination() {
    let mut bytes = b"startup note\nVELUNE_LOOPBACK_READY 12345\n".to_vec();
    Frame::control(Kind::Open, 27).write(&mut bytes).unwrap();
    let mut input = Cursor::new(bytes);
    assert_eq!(read_ready(&mut input).unwrap(), 12345);
    let frame = Frame::read(&mut input).unwrap();
    assert!(matches!(frame.kind, Kind::Open));
    assert_eq!(frame.id, 27);

    let open_with_port = [1, 0, 0, 0, 27, 0, 0, 0, 2, 0x30, 0x39];
    assert!(Frame::read(&mut open_with_port.as_slice()).is_err());
    assert!(read_ready(&mut vec![b'x'; STARTUP_LIMIT + 1].as_slice()).is_err());
}
