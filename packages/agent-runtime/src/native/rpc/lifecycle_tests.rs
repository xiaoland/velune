//! Process lifecycle faults of the native control connection, driven by real child processes.
use super::*;
use velune_test_support::TempRoot;

fn spawn(home: &TempRoot, source: &str) -> RpcClient {
    let script = home.join("runtime.py");
    std::fs::write(&script, source).unwrap();
    let mut command = velune_process::command("python3");
    command.arg(script);
    RpcClient::spawn_at(
        command,
        &crate::execution::ExecutionTarget::Local,
        Some(home.path()),
    )
    .unwrap()
}

fn alive(pid: &str) -> bool {
    let output = velune_process::command("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&output.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

const ECHO: &str = r#"import json,sys
def reply(request, result):
    print(json.dumps({'jsonrpc':'2.0','id':request['id'],'result':result}),flush=True)
"#;

#[test]
fn banner_and_blank_lines_before_a_response_do_not_end_the_connection() {
    let home = TempRoot::new("rpc-banner");
    let mut rpc = spawn(
        &home,
        &format!(
            "{ECHO}
for line in sys.stdin:
    request=json.loads(line)
    print('npm warn deprecated something',flush=True)
    print('',flush=True)
    print('{{not json',flush=True)
    reply(request, {{'ok': True}})
"
        ),
    );
    for _ in 0..2 {
        let response = rpc.request("fixture/ping", &json!({})).unwrap();
        assert_eq!(response["ok"], true);
    }
}

#[test]
fn exit_code_and_the_last_stderr_lines_reach_the_failure() {
    let home = TempRoot::new("rpc-exit-status");
    let mut rpc = spawn(
        &home,
        &format!(
            "{ECHO}
for line in sys.stdin:
    sys.stderr.write('HEAD-LINE\\n' + 'x' * (3 * 1024 * 1024) + '\\nFATAL-TAIL: model rejected\\n')
    sys.stderr.flush()
    sys.exit(3)
"
        ),
    );
    let error = rpc.request("fixture/crash", &json!({})).unwrap_err();
    let detail = error.to_string();
    assert!(
        detail.contains("exit status: 3"),
        "{}",
        &detail[..200.min(detail.len())]
    );
    assert!(detail.contains("HEAD-LINE") && detail.contains("FATAL-TAIL: model rejected"));
}

#[test]
fn stopping_gives_the_runtime_a_chance_to_clean_up_before_the_kill() {
    let home = TempRoot::new("rpc-sigterm-grace");
    let marker = home.join("cleaned-up");
    let mut rpc = spawn(
        &home,
        &format!(
            "{ECHO}import signal
def term(*_):
    open({marker:?}, 'w').write('done')
    sys.exit(0)
signal.signal(signal.SIGTERM, term)
for line in sys.stdin:
    reply(json.loads(line), {{}})
"
        ),
    );
    rpc.request("fixture/ready", &json!({})).unwrap();
    rpc.shutdown();
    assert!(marker.exists(), "SIGTERM handler must run before SIGKILL");
}

#[test]
fn stopping_also_ends_descendants_that_left_the_process_group() {
    let home = TempRoot::new("rpc-escaped-descendant");
    let pid_file = home.join("escaped.pid");
    let mut rpc = spawn(
        &home,
        &format!(
            "{ECHO}import subprocess
child = subprocess.Popen(['sleep','300'], start_new_session=True)
open({pid_file:?}, 'w').write(str(child.pid))
for line in sys.stdin:
    reply(json.loads(line), {{}})
"
        ),
    );
    rpc.request("fixture/ready", &json!({})).unwrap();
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    assert!(alive(&pid));
    rpc.shutdown();
    assert!(
        !alive(&pid),
        "the session-leader helper must not outlive the runtime"
    );
}
