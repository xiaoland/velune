use super::*;
use crate::execution::{
    DetachedSessionHandle, DetachedSessionState, ExecutionTarget, StreamStderr,
};
use std::{
    env, fs,
    io::{BufRead, BufReader},
    thread,
    time::Instant,
};
use velune_process::command;

const WAIT: Duration = Duration::from_secs(15);

fn deployed_target() -> ExecutionTarget {
    assert_eq!(
        env::var("VELUNE_LIVE_CLOUDFLARE_ACCEPTANCE").as_deref(),
        Ok("1")
    );
    let worker = env::var("VELUNE_LIVE_CLOUDFLARE_WORKER").expect("temporary Worker name");
    let suffix = worker
        .strip_prefix("velune-sandbox-accept-")
        .expect("temporary Worker prefix");
    assert!(suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let home = fs::canonicalize(env::var_os("VELUNE_HOME").expect("isolated home")).unwrap();
    assert!(home.starts_with("/private/tmp"));
    assert!(
        home.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("velune-cf-live-accept.")
    );
    let entries: Vec<_> = fs::read_dir(home.join("runtime-environment-credentials"))
        .unwrap()
        .collect::<std::io::Result<_>>()
        .unwrap();
    assert_eq!(entries.len(), 1);
    let credential: serde_json::Value =
        serde_json::from_slice(&fs::read(entries[0].path()).unwrap()).unwrap();
    let endpoint = credential["target"]["endpoint_url"]
        .as_str()
        .expect("saved endpoint");
    let sandbox = credential["target"]["sandbox_id"]
        .as_str()
        .expect("saved sandbox");
    let expected_host_prefix = format!("{worker}.");
    let parsed = Url::parse(endpoint).expect("valid saved target");
    assert_eq!(parsed.scheme(), "https");
    assert!(parsed.host_str().is_some_and(
        |host| host.starts_with(&expected_host_prefix) && host.ends_with(".workers.dev")
    ));
    assert_eq!(sandbox, "live-accept");
    let bearer = credential["bearer"].as_str().expect("saved bearer");
    ExecutionTarget::CloudflareSandbox(
        CloudflareSandboxTarget::new(endpoint.into(), sandbox.into())
            .with_auth_token(Some(bearer.into())),
    )
}

fn lines(reader: impl Read + Send + 'static) -> mpsc::Receiver<io::Result<String>> {
    let (out, input) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            if out.send(line).is_err() {
                break;
            }
        }
    });
    input
}

fn line(input: &mpsc::Receiver<io::Result<String>>) -> String {
    input
        .recv_timeout(WAIT)
        .expect("timely WebSocket output")
        .expect("valid WebSocket output")
}

fn direct(target: &ExecutionTarget) {
    let started = Instant::now();
    let mut interactive = command("node");
    interactive.args([
        "-e",
        r#"
        const rl = require('node:readline').createInterface({input: process.stdin});
        rl.on('line', line => {
            process.stderr.write('diagnostic:' + line + '\n');
            process.stdout.write(line.toUpperCase() + '\n');
        });
        rl.on('close', () => process.stdout.write('EOF\n'));
    "#,
    ]);
    let mut stream = target
        .prepare_interactive(interactive, None, &Default::default())
        .unwrap()
        .spawn(WAIT)
        .unwrap_or_else(|error| panic!("live WebSocket spawn failed: {error:?}"));
    let output = lines(stream.stdout);
    let StreamStderr::Captured(stderr) = stream.stderr else {
        panic!("expected remote stderr");
    };
    for (input, expected) in [("first", "FIRST"), ("second", "SECOND")] {
        stream
            .input
            .write(format!("{input}\n").into_bytes(), Instant::now() + WAIT)
            .unwrap();
        assert_eq!(line(&output), expected);
        let diagnostic = format!("diagnostic:{input}\n");
        let deadline = Instant::now() + WAIT;
        while !stderr
            .lock()
            .unwrap()
            .windows(diagnostic.len())
            .any(|bytes| bytes == diagnostic.as_bytes())
        {
            assert!(Instant::now() < deadline, "stderr must arrive before EOF");
            thread::sleep(Duration::from_millis(20));
        }
    }
    drop(stream.input);
    assert_eq!(line(&output), "EOF");
    assert!(matches!(
        output.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    assert_eq!(
        stream.child.try_wait().unwrap().as_deref(),
        Some("exit status: 0")
    );

    let mut check = command("sh");
    check.args([
        "-ec",
        r#"
        test "$TZ" = "Asia/Shanghai"
        test "$LANG" = "en_US.UTF-8"
        test "$(id -u)" = 1000
        test -d /workspace/accept-git/.git
        git -C /workspace/accept-git rev-parse --verify HEAD >/dev/null
        cd /workspace/accept-dir
        printf 'print("container-build-ok")\n' > build.py
        python3 -m py_compile build.py
        python3 build.py
        id -u
        node --version
        git --version
        python3 --version
        claude --version
    "#,
    ]);
    let versions = String::from_utf8(target.output(check, None, None).unwrap()).unwrap();
    let actual: Vec<_> = versions.lines().collect();
    assert_eq!(actual.len(), 6);
    assert_eq!(actual[0], "container-build-ok");
    assert_eq!(actual[1], "1000");
    assert!(actual[2].starts_with('v') && actual[3].starts_with("git version "));
    assert!(actual[4].starts_with("Python ") && actual[5].contains("Claude Code"));
    eprintln!(
        "   Tools: {} / {} / {} / {}",
        actual[2], actual[3], actual[4], actual[5]
    );
    eprintln!(
        "5. Live WSS stdio, EOF/0, non-root tools, and DO settings passed in {:.2?}",
        started.elapsed()
    );
}

fn detached(target: &ExecutionTarget) {
    let started = Instant::now();
    let mut process = command("node");
    process.args([
        "-e",
        r#"
        const tick = (id) => console.log(JSON.stringify({tick: id}));
        tick(1);
        setTimeout(() => tick(2), 1000);
        setTimeout(() => tick(3), 1700);
        setTimeout(() => tick(4), 2200);
        const rl = require('node:readline').createInterface({input: process.stdin});
        rl.on('line', line => console.log(JSON.stringify({live: JSON.parse(line).message})));
        process.on('SIGTERM', () => process.exit(0));
    "#,
    ]);
    let mut connected = target
        .launch_detached(
            process,
            None,
            &Default::default(),
            "cf-live-session",
            "cf-live-generation",
            None,
        )
        .unwrap();
    let cursor = connected.status.cursor + 1;
    let first = BufReader::new(&mut connected.output)
        .lines()
        .next()
        .expect("first tick")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&first).unwrap(),
        json!({"tick": 1})
    );
    let handle: DetachedSessionHandle =
        serde_json::from_slice(&serde_json::to_vec(&connected.handle).unwrap()).unwrap();
    assert!(!handle.target.has_auth_token());
    drop(connected);

    let status = target.inspect_detached(&handle).unwrap();
    assert_eq!(status.status, DetachedSessionState::Running);
    thread::sleep(Duration::from_millis(2500));

    let attached = target
        .attach_detached(&handle, cursor)
        .unwrap()
        .expect("reattached session");
    assert_eq!(attached.status.cursor, cursor);
    let output = lines(attached.output);
    for tick in 2..=4 {
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line(&output)).unwrap(),
            json!({"tick": tick})
        );
    }
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line(&output)).unwrap(),
        json!({"type": "velune_detached_replay_complete"})
    );
    attached
        .input
        .write(
            b"{\"message\":\"after-replay\"}\n".to_vec(),
            Instant::now() + WAIT,
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line(&output)).unwrap(),
        json!({"type": "velune_detached_input", "frame": {"message": "after-replay"}})
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line(&output)).unwrap(),
        json!({"live": "after-replay"})
    );
    assert_eq!(
        target.terminate_detached(&handle).unwrap().status,
        DetachedSessionState::Terminated
    );
    let exit: serde_json::Value = serde_json::from_str(&line(&output)).unwrap();
    assert_eq!(
        exit,
        json!({"type": "velune_detached_exit", "exit_code": 0})
    );
    assert!(matches!(
        target.inspect_detached(&handle).unwrap().status,
        DetachedSessionState::Finished | DetachedSessionState::Terminated
    ));
    eprintln!(
        "6. Detached WSS disconnect, cursor replay, live output, and termination passed in {:.2?}",
        started.elapsed()
    );
}

#[test]
#[ignore = "uses the paid Cloudflare sandbox deployed by cloudflare_live_application"]
fn cloudflare_live_wss() {
    let target = deployed_target();
    direct(&target);
    detached(&target);
}
