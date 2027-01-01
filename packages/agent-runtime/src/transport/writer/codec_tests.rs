use super::*;

#[test]
fn bounded_encoder_refuses_large_fragment_before_copy_and_includes_newline() {
    let text = "x".repeat(1024 * 1024);
    let mut encoder = BoundedEncoder {
        bytes: Vec::new(),
        limit: 1024,
        overflow: io::ErrorKind::InvalidInput,
    };
    encoder.write_all(b"prefix").unwrap();
    assert_eq!(
        encoder.write_all(text.as_bytes()).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(encoder.bytes.capacity() <= 1024);
    assert_eq!(encoder.bytes, b"prefix");
    assert_eq!(
        OwnedFrame::encode_json(&text, 1024, 1024, io::ErrorKind::InvalidInput)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(OwnedFrame::encode_json(&"abc", 5, 5, io::ErrorKind::InvalidInput).is_err());
    let frame = OwnedFrame::encode_json(&"abc", 6, 6, io::ErrorKind::InvalidInput).unwrap();
    assert_eq!(frame.bytes, b"\"abc\"\n");
    assert_eq!(frame.bytes.capacity(), 6);
}

#[cfg(unix)]
struct ActualPipe {
    child: crate::process_tree::ProcessTree,
    root: std::path::PathBuf,
    output: mpsc::Receiver<String>,
}
#[cfg(unix)]
impl ActualPipe {
    fn new(fail: bool) -> (Self, PipeWriter) {
        use std::io::BufRead;
        use std::os::unix::fs::PermissionsExt;
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let root = std::env::temp_dir().join(format!(
            "velune-writer-lifetime-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = velune_process::command("/usr/bin/python3");
        command
            .arg("-u")
            .arg("-c")
            .arg(
                r#"
import pathlib,sys,time
root=pathlib.Path(sys.argv[1])
print('ready',flush=True)
first=sys.stdin.buffer.read(1)
print('actual-first-byte',flush=True)
while not (root/'release').exists(): time.sleep(.001)
if sys.argv[2]=='fail': sys.exit(0)
rest=sys.stdin.buffer.readline()
print(len(first)+len(rest),flush=True)
"#,
            )
            .arg(&root)
            .arg(if fail { "fail" } else { "success" })
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = crate::process_tree::ProcessTree::spawn(&mut command).unwrap();
        let writer = PipeWriter::new(child.take_stdin().unwrap()).unwrap();
        let mut stdout = std::io::BufReader::new(child.take_stdout().unwrap());
        let (sender, output) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            while stdout.read_line(&mut line).unwrap_or(0) != 0 {
                if sender.send(line.trim().to_owned()).is_err() {
                    break;
                }
                line.clear();
            }
        });
        let gate = Self {
            child,
            root,
            output,
        };
        assert_eq!(gate.line(), "ready");
        (gate, writer)
    }
    fn line(&self) -> String {
        self.output
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
    }
    fn release(&self) {
        std::fs::write(self.root.join("release"), []).unwrap();
    }
}
#[cfg(unix)]
impl Drop for ActualPipe {
    fn drop(&mut self) {
        self.child.stop();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
#[cfg(unix)]
struct LifetimeSignal(mpsc::Sender<()>);
#[cfg(unix)]
impl Drop for LifetimeSignal {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

#[cfg(unix)]
#[test]
fn actual_lifetime_survives_blocked_write_observation_timeout_and_receipt_drop() {
    for fail in [false, true] {
        let (gate, writer) = ActualPipe::new(fail);
        let mut bytes = Vec::with_capacity(10 * 1024 * 1024);
        bytes.resize(9 * 1024 * 1024, b'x');
        bytes.push(b'\n');
        let length = bytes.len();
        let (released, lifetime) = mpsc::channel();
        let mut frame = OwnedFrame::new(bytes, 16 * 1024 * 1024);
        frame.retain_lifetime(Arc::new(LifetimeSignal(released)));
        let mut receipt = writer
            .try_enqueue(
                frame,
                WriteClass::Ordinary,
                Instant::now() + std::time::Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(
            gate.line(),
            "actual-first-byte",
            "actual write_all entered the full pipe"
        );
        assert!(receipt.try_outcome().is_none());
        receipt.deadline = Instant::now() - std::time::Duration::from_millis(1);
        assert!(matches!(
            receipt.try_outcome(),
            Some(WriteOutcome::ObservationTimeout { .. })
        ));
        drop(receipt);
        assert!(matches!(
            lifetime.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert_eq!(writer.usage.lock().unwrap().ordinary_count, 1);
        gate.release();
        if !fail {
            assert_eq!(gate.line(), length.to_string());
        }
        lifetime
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let usage = writer.usage.lock().unwrap();
        assert_eq!(usage.ordinary_count, 0);
        assert_eq!(usage.ordinary_bytes, 0);
        assert_eq!(
            usage.failed, fail,
            "release or real IO error reached physical terminal"
        );
    }
}

#[cfg(unix)]
#[test]
fn not_admitted_returns_the_original_buffer_and_lifetime_until_caller_disposes_it() {
    let (_gate, writer) = ActualPipe::new(false);
    let (released, lifetime) = mpsc::channel();
    let mut frame = OwnedFrame::new(b"not-dispatched\n".to_vec(), 1024);
    let pointer = frame.bytes.as_ptr();
    let capacity = frame.bytes.capacity();
    frame.retain_lifetime(Arc::new(LifetimeSignal(released)));
    let rejected = match writer.try_enqueue(
        frame,
        WriteClass::Ordinary,
        Instant::now() - std::time::Duration::from_millis(1),
    ) {
        Ok(_) => panic!("expired admission unexpectedly dispatched"),
        Err(rejected) => rejected,
    };
    assert_eq!(rejected.error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(rejected.frame.bytes.as_ptr(), pointer);
    assert_eq!(rejected.frame.bytes.capacity(), capacity);
    assert!(matches!(
        lifetime.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert_eq!(writer.usage.lock().unwrap().ordinary_count, 0);
    drop(rejected);
    lifetime
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
}
