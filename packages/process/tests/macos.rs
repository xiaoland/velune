#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Read};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;
use velune_process::{Group, command, prepare_group};

#[test]
fn stopping_nested_workers_in_separate_sessions_needs_no_external_tools() {
    // Keep PATH changes in a subprocess. The runtime and its helper hold stdout
    // open until the last independently grouped grandchild exits.
    if std::env::var_os("VELUNE_TEST_NO_TOOLS").is_none() {
        let outcome = command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "stopping_nested_workers_in_separate_sessions_needs_no_external_tools",
                "--nocapture",
            ])
            .env("VELUNE_TEST_NO_TOOLS", "1")
            .env("PATH", "")
            .status()
            .unwrap();
        assert!(
            outcome.success(),
            "process cleanup failed with an empty PATH"
        );
        return;
    }

    let mut runtime = command("/usr/bin/python3");
    runtime
        .args([
            "-c",
            r#"
import subprocess, sys
helper = subprocess.Popen([sys.executable, '-c', '''
import signal, subprocess
# Exceed one small process-list buffer. The grandchildren must be found
# before the helper exits and matched again after reparenting.
signal.signal(signal.SIGTERM, signal.SIG_IGN)
workers = [subprocess.Popen(['/bin/sleep', '6'], start_new_session=True) for _ in range(17)]
signal.signal(signal.SIGTERM, signal.SIG_DFL)
print("ready", flush=True)
for worker in workers:
    worker.wait()
'''])
helper.wait()
"#,
        ])
        .stdout(Stdio::piped());
    prepare_group(&mut runtime);
    let mut child = runtime.spawn().unwrap();
    let mut group = Group::containing(&child).unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "ready");

    group.terminate(Duration::from_millis(100), true);
    child.wait().unwrap();
    let (closed, eof) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = closed.send(stdout.read_to_end(&mut Vec::new()).is_ok());
    });
    assert_eq!(
        eof.recv_timeout(Duration::from_secs(2)),
        Ok(true),
        "the detached grandchild still holds the output pipe"
    );
}
