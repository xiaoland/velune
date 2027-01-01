use super::{ClaudeCageTarget, ExecutionTarget, LocalCageTarget, SshTarget};
use crate::{probe::ProbeBudget, process_tree::ProcessTree};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{BufRead, BufReader, Write},
    os::unix::ffi::OsStringExt,
    path::Path,
    process::Stdio,
    sync::mpsc,
    thread,
    time::Duration,
};
use velune_process::command;
use velune_test_support::{TempRoot, wait_until};

fn ssh_fixture(root: &TempRoot, script: &str) -> SshTarget {
    SshTarget {
        binary: root.executable("ssh", script),
        destination: "guest-alias".into(),
        port: Some(2222),
    }
}

const GUEST_SSH: &str = r#"#!/bin/sh
set -eu
while [ "$1" != guest-alias ]; do
    case "$1" in
        -o|-p) shift 2 ;;
        -T|-a|-x) shift ;;
        *) exit 77 ;;
    esac
done
[ "$#" -eq 2 ]
export VELUNE_BOOTSTRAP_REMOVE_ME=present
exec /bin/sh -c "$2"
"#;

#[test]
fn repository_identity_is_read_on_each_execution_target() {
    let root = TempRoot::new("execution-repository");
    let common = root.dir("repo/.git").canonicalize().unwrap();
    root.dir("repo/.git/objects");
    root.write("repo/.git/HEAD", "ref: refs/heads/main\n");
    root.write(
        "repo/.git/config",
        "[remote \"origin\"]\nurl = ssh://git@forge.example:22/org/Xenix.git\n",
    );
    let main = root.dir("repo/subdir");
    let checkout = root.dir("elsewhere/分支").canonicalize().unwrap();
    let admin = root
        .dir("repo/.git/worktrees/branch")
        .canonicalize()
        .unwrap();
    root.write(
        "elsewhere/分支/.git",
        format!("gitdir: {}\n", admin.display()),
    );
    root.write("repo/.git/worktrees/branch/commondir", "../..\n");
    root.write(
        "repo/.git/worktrees/branch/gitdir",
        format!("{}\n", checkout.join(".git").display()),
    );
    root.write(
        "repo/.git/worktrees/branch/HEAD",
        "ref: refs/heads/topic/branch\n",
    );
    let plain = root.dir("plain");
    let symlink = root.join("alias");
    std::os::unix::fs::symlink(&checkout, &symlink).unwrap();
    let ssh = ssh_fixture(&root, GUEST_SSH);
    let cage = root.executable(
        "cage",
        r#"#!/bin/sh
set -eu
[ "$1 $2 $3" = "run --workdir /" ]
shift 3
exec "$@"
"#,
    );
    for target in [
        ExecutionTarget::Local,
        ExecutionTarget::Ssh(ssh.clone()),
        ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(ssh)),
        ExecutionTarget::ClaudeCageLocal(LocalCageTarget { binary: cage }),
    ] {
        // Each repository lookup gets its own deadline, as in production.
        let lookup = |path: &Path| {
            target
                .repository_checkout(path, &ProbeBudget::new(Duration::from_secs(5)))
                .unwrap_or_else(|error| {
                    panic!("repository lookup for {path:?} on {target:?}: {error}")
                })
        };
        let main = lookup(&main).unwrap();
        let linked = lookup(&checkout).unwrap();
        assert_eq!(main.common_dir, common);
        assert_eq!(linked.common_dir, common);
        assert_eq!(linked.root, checkout);
        assert_eq!(main.main_root.as_ref(), Some(&main.root));
        assert_eq!(linked.main_root, None);
        assert_eq!(linked.branch.as_deref(), Some("topic/branch"));
        assert_eq!(main.branch.as_deref(), Some("main"));
        assert!(lookup(&plain).is_none());
        let replay = target
            .observe_directory(&symlink, &ProbeBudget::new(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(replay.canonical_cwd, checkout);
        assert_eq!(replay.checkout, Some(linked));
        assert_eq!(
            replay.repository_origin.as_deref(),
            Some("forge.example/org/Xenix"),
        );
        let standalone = target
            .observe_directory(&plain, &ProbeBudget::new(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(standalone.canonical_cwd, plain.canonicalize().unwrap());
        assert!(standalone.checkout.is_none());
        assert!(standalone.repository_origin.is_none());
    }
}

#[test]
fn a_separate_git_directory_is_never_reported_as_the_main_checkout() {
    let root = TempRoot::new("execution-separate-git-dir");
    let work = root.dir("main");
    let common = root.dir("metadata").join(".git");
    let linked = root.join("linked");
    let git = |args: &[&str]| {
        let output = command("git")
            .args(args)
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--separate-git-dir", common.to_str().unwrap()]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "--allow-empty",
        "-m",
        "fixture",
    ]);
    git(&["worktree", "add", "-b", "topic", linked.to_str().unwrap()]);
    for target in [
        ExecutionTarget::Local,
        ExecutionTarget::Ssh(ssh_fixture(&root, GUEST_SSH)),
    ] {
        let budget = ProbeBudget::new(Duration::from_secs(5));
        let main = target.repository_checkout(&work, &budget).unwrap().unwrap();
        let branch = target
            .repository_checkout(&linked, &budget)
            .unwrap()
            .unwrap();
        assert_eq!(main.common_dir, common.canonicalize().unwrap());
        assert_eq!(main.common_dir, branch.common_dir);
        assert_eq!(main.main_root.as_ref(), Some(&work.canonicalize().unwrap()));
        assert!(
            branch
                .main_root
                .as_ref()
                .is_none_or(|path| path == &main.root),
            "metadata storage is not a verified checkout: {branch:?}"
        );
    }
}

#[test]
fn claude_code_mode_is_specific_to_the_selected_account_even_with_shared_projects() {
    let root = TempRoot::new("claude-mode");
    let account = root.dir("workbench");
    let other = root.dir("other");
    std::os::unix::fs::symlink(root.dir("workbench/projects"), other.join("projects")).unwrap();
    root.write(
        "workbench/settings.json",
        r#"{"env":{"CLAUDE_CODE_EXPERIMENTAL_CODE_MODE":"1","OTHER":"private"}}"#,
    );
    for target in [
        ExecutionTarget::Local,
        ExecutionTarget::Ssh(ssh_fixture(&root, GUEST_SSH)),
    ] {
        assert!(target.claude_code_mode(&account).unwrap());
        assert!(!target.claude_code_mode(&other).unwrap());
    }
}

#[test]
fn claude_history_reads_the_same_unicode_transcript_locally_and_over_ssh() {
    use crate::{
        conversation::MessageBlock,
        history::{self, HistoryConfig},
        version::RuntimeKind,
    };

    let root = TempRoot::new("python-helper-history");
    let cwd = root.dir("客机 'project'");
    let sessions = root.dir("projects");
    let native_id = "00000000-0000-4000-8000-000000000001";
    let record = json!({
        "uuid": "first", "sessionId": native_id, "cwd": cwd, "type": "user",
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {"role": "user", "content": "从独立历史文件读取"}
    });
    root.write(
        format!("projects/fixture/{native_id}.jsonl"),
        format!("{record}\n"),
    );

    for execution in [
        ExecutionTarget::Local,
        ExecutionTarget::Ssh(ssh_fixture(&root, GUEST_SSH)),
    ] {
        let config = HistoryConfig {
            kind: RuntimeKind::ClaudeCode,
            execution,
            environment_settings: Default::default(),
            os_home: Some(root.to_path_buf()),
            binary: root.join("unused-claude"),
            node_binary: root.join("unused-node"),
            resources_directory: root.to_path_buf(),
            root: sessions.clone(),
            home: root.to_path_buf(),
        };
        let (history, _) = history::read(&config, "claude", native_id)
            .unwrap_or_else(|error| panic!("{}", error.full_message()))
            .into_parts();
        assert_eq!(history.cwd.as_deref(), cwd.to_str());
        let [message] = history.messages.as_slice() else {
            panic!("Claude history must include the recorded message");
        };
        assert!(matches!(
            message.blocks.as_slice(),
            [MessageBlock::Text { text }] if text == "从独立历史文件读取"
        ));
    }
}

#[test]
fn cage_launch_preserves_ssh_quoting_and_guest_startup_data() {
    let root = TempRoot::new("bootstrap-cage");
    let cwd = root.dir("客机 'project'").canonicalize().unwrap();
    let target = ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(ssh_fixture(&root, GUEST_SSH)));
    let argument = "客机 'argument' \"; $(exit 99)";
    let value = "secret 'value'\nnext line";
    let input = b"first runtime stdin record\n";
    let mut launch = target.python();
    launch
        .args([
            "-c",
            r#"import json, os, sys
print(json.dumps([sys.argv[1], os.environ["VELUNE_BOOTSTRAP_TEST"], os.getenv("VELUNE_BOOTSTRAP_REMOVE_ME"), os.getcwd(), sys.stdin.read()]))
"#,
            argument,
        ])
        .env("VELUNE_BOOTSTRAP_TEST", value)
        .env_remove("VELUNE_BOOTSTRAP_REMOVE_ME")
        .current_dir(&cwd);

    let prepared = target.prepare_helper(launch).unwrap();
    // Enforce guest isolation at the SSH boundary. The guest reports what
    // actually arrived, including quoting, removals and the first stdin record.
    let ssh = &prepared.command;
    assert_ne!(ssh.get_current_dir(), Some(cwd.as_path()));
    assert!(
        !ssh.get_envs()
            .any(|(key, _)| key == "VELUNE_BOOTSTRAP_TEST")
    );
    let args: Vec<_> = ssh.get_args().map(|arg| arg.to_str().unwrap()).collect();
    for flag in ["-T", "-a", "-x"] {
        assert!(args.contains(&flag), "missing {flag}");
    }
    for option in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "PermitLocalCommand=no",
        "ClearAllForwardings=yes",
    ] {
        assert!(
            args.windows(2).any(|pair| pair == ["-o", option]),
            "missing {option}"
        );
    }
    assert!(args.windows(2).any(|pair| pair == ["-p", "2222"]));
    for private in [
        "secret",
        "VELUNE_BOOTSTRAP_TEST",
        "客机",
        cwd.to_str().unwrap(),
    ] {
        assert!(!args.iter().any(|arg| arg.contains(private)));
    }

    let output = super::super::run_prepared(prepared, Some(input.to_vec())).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap(),
        json!([
            argument,
            value,
            null,
            cwd,
            std::str::from_utf8(input).unwrap()
        ]),
    );
}

#[test]
fn cage_claude_inherits_the_guest_default_profile_and_preserves_explicit_profiles() {
    let root = TempRoot::new("bootstrap-cage-claude-profile");
    let ssh = ssh_fixture(
        &root,
        &GUEST_SSH.replace(
            "exec /bin/sh",
            "export HOME=/home/guest CLAUDE_CONFIG_DIR=/home/guest/inherited\nexec /bin/sh",
        ),
    );
    let cage_cli = root.executable(
        "cage",
        r#"#!/bin/sh
set -eu
[ "$1" = run ] && [ "$2" = --workdir ] && [ "$3" = / ] || exit 77
shift 3
export HOME=/home/guest CLAUDE_CONFIG_DIR=/home/guest/inherited
exec "$@"
"#,
    );
    let default_config = Path::new("/home/guest/.claude/");
    let isolated_config = Path::new("/home/guest/custom-claude");
    for target in [
        ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(ssh.clone())),
        ExecutionTarget::ClaudeCageLocal(LocalCageTarget { binary: cage_cli }),
        ExecutionTarget::Ssh(ssh),
    ] {
        for (agent_dir, os_home) in [
            (default_config, None),
            (isolated_config, None),
            (default_config, Some(Path::new("/home/managed"))),
        ] {
            let mut launch = target.python();
            launch
                .args([
                    "-c",
                    "import json, os; print(json.dumps([os.getenv('HOME'), os.getenv('CLAUDE_CONFIG_DIR')]))",
                ])
                .env("CLAUDE_CONFIG_DIR", agent_dir);
            let settings = Default::default();
            let prepared = target.prepare_claude(launch, os_home, &settings).unwrap();
            let crate::execution::InteractiveCommand::Process(mut prepared) = prepared else {
                panic!("Cage and SSH use the bootstrap process");
            };
            prepared
                .command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            let mut transport = ProcessTree::spawn(&mut prepared.command).unwrap();
            let mut stdin = transport.take_stdin().unwrap();
            let stdout = transport.take_stdout().unwrap();
            let (send, output) = mpsc::sync_channel(1);
            let reader = thread::spawn(move || {
                let mut line = String::new();
                let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
                let _ = send.send(result);
            });
            stdin.write_all(&prepared.input_prefix).unwrap();
            let budget = Duration::from_secs(8);
            let output = output.recv_timeout(budget).unwrap().unwrap();
            drop(stdin);
            assert!(wait_until(budget, || transport
                .try_wait()
                .unwrap()
                .is_some()));
            assert!(transport.try_wait().unwrap().unwrap().success());
            reader.join().unwrap();
            let config = if agent_dir == default_config
                && os_home.is_none()
                && !matches!(target, ExecutionTarget::Ssh(_))
            {
                None
            } else {
                Some(agent_dir)
            };
            assert_eq!(
                serde_json::from_str::<Value>(&output).unwrap(),
                json!([os_home.unwrap_or(Path::new("/home/guest")), config]),
                "{target:?}",
            );
        }
    }
}

#[test]
fn cage_interactive_bootstrap_forwards_records_while_stdin_remains_open() {
    let root = TempRoot::new("bootstrap-interactive");
    let target = ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(ssh_fixture(&root, GUEST_SSH)));
    let mut launch = target.python();
    launch.args([
        "-u",
        "-c",
        r#"import sys
for record in sys.stdin:
    print("guest: " + record, end="")
"#,
    ]);
    let mut prepared = target.prepare(launch, None).unwrap();
    prepared
        .command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut transport = ProcessTree::spawn(&mut prepared.command).unwrap();
    let mut stdin = transport.take_stdin().unwrap();
    let stdout = transport.take_stdout().unwrap();
    let (send, records) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if send.send(line).is_err() {
                break;
            }
        }
    });

    prepared
        .input_prefix
        .extend_from_slice("第一条\n".as_bytes());
    stdin.write_all(&prepared.input_prefix).unwrap();
    let deadline = Duration::from_secs(8);
    assert_eq!(
        records.recv_timeout(deadline).unwrap().unwrap(),
        "guest: 第一条"
    );
    stdin.write_all(b"second record\n").unwrap();
    assert_eq!(
        records.recv_timeout(deadline).unwrap().unwrap(),
        "guest: second record"
    );

    drop(stdin);
    let mut status = None;
    assert!(wait_until(deadline, || {
        status = transport.try_wait().unwrap();
        status.is_some()
    }));
    assert!(status.unwrap().success());
    reader.join().unwrap();
}

#[test]
fn bootstrap_rejects_unrepresentable_launch_data_before_execution() {
    let root = TempRoot::new("bootstrap-invalid");
    let target = ExecutionTarget::Ssh(ssh_fixture(&root, "#!/bin/sh\nexit 77\n"));
    let mut launch = target.python();
    launch.current_dir(r"C:\guest\project");
    assert!(target.prepare_helper(launch).is_err());
    let mut launch = target.python();
    launch.arg(OsString::from_vec(vec![0xff]));
    assert!(target.prepare_helper(launch).is_err());
}

#[test]
fn bootstrap_timeout_reclaims_the_transport_process_tree() {
    let root = TempRoot::new("bootstrap-timeout");
    let ssh = ssh_fixture(
        &root,
        r#"#!/bin/sh
/bin/sleep 60 &
echo "$!" > "${0%/*}/descendant"
wait
"#,
    );
    let target = ExecutionTarget::Ssh(ssh);
    let budget = ProbeBudget::new(Duration::from_secs(8));
    let error = target
        .probe_output(target.python(), None, None, &budget)
        .unwrap_err();
    assert_eq!(error.code(), "timeout");

    let descendant = root.read("descendant");
    assert!(
        wait_until(Duration::from_secs(2), || {
            let output = command("ps")
                .args(["-p", descendant.trim(), "-o", "stat="])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&output.stdout);
            !output.status.success() || state.trim().is_empty() || state.trim().starts_with('Z')
        }),
        "bootstrap transport left a live descendant"
    );
}

#[test]
fn detached_ssh_replays_one_turn_after_local_connection_drops() {
    use super::DetachedSessionState;
    use std::io::Read;
    use std::time::Instant;

    let root = TempRoot::new("bootstrap-detached");
    let ssh = ssh_fixture(&root, GUEST_SSH);
    let target = ExecutionTarget::Ssh(ssh.clone());
    let guest_dir = root.dir("guest supervisor");
    let lane = root.dir("launch");
    let native = root.dir("native");
    use crate::management::{Canonical, OverlayInput, session_home};
    let resources = session_home::prepare(
        velune_conversation::RuntimeKind::ClaudeCode,
        &[
            OverlayInput {
                id: "private",
                name: "private",
                canonical: &Canonical::Instructions {
                    body: "private startup instruction".into(),
                },
            },
            OverlayInput {
                id: "review",
                name: "review",
                canonical: &Canonical::PathRule {
                    pattern: "src/**/*.rs".into(),
                    body: "Only for this launch".into(),
                },
            },
        ],
        &target,
        &lane,
        Some(&native),
    )
    .unwrap();
    let mut launch = target.python();
    launch.args([
        "-u",
        "-c",
        r#"import json, sys, time
from pathlib import Path
import os
lane=Path(sys.argv[1])
rule=Path(os.environ["CLAUDE_CONFIG_DIR"])/"rules/review.md"
assert "Only for this launch" in rule.read_text()
instructions=Path(sys.argv[sys.argv.index("--append-system-prompt-file")+1])
assert instructions.read_text()=="private startup instruction"
(lane/"path").write_text(str(instructions))
line = sys.stdin.readline()
print("guest diagnostic", file=sys.stderr)
for _ in range(500):
    if (lane/"continue").exists():
        break
    time.sleep(0.01)
assert instructions.read_text()=="private startup instruction"
assert rule.exists()
print(json.dumps({"type":"result", "input":json.loads(line)}))
"#,
    ]);
    launch.arg(&lane).env("CLAUDE_CONFIG_DIR", &native);
    let first = target
        .launch_detached(
            resources.launch(&target, launch),
            None,
            &Default::default(),
            "native-session",
            "turn",
            Some(&guest_dir),
        )
        .unwrap();
    assert_eq!(first.status.status, DetachedSessionState::Running);
    let handle = serde_json::from_value(serde_json::to_value(&first.handle).unwrap()).unwrap();
    first
        .input
        .write(
            b"{\"type\":\"user\"}\n".to_vec(),
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
    assert!(wait_until(Duration::from_secs(3), || {
        target
            .inspect_detached(&handle)
            .is_ok_and(|status| status.head >= 1)
    }));
    drop(first);
    drop(resources);
    let config = std::fs::read_to_string(lane.join("path")).unwrap();
    assert!(Path::new(&config).is_file());
    let reattached = target.attach_detached(&handle, 0).unwrap().unwrap();
    assert_eq!(reattached.status.status, DetachedSessionState::Running);
    drop(reattached);
    std::fs::write(lane.join("continue"), "").unwrap();

    let wrong = ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(ssh));
    assert_eq!(wrong.inspect_detached(&handle).unwrap_err().code(), "stale");

    assert!(wait_until(Duration::from_secs(3), || {
        target
            .inspect_detached(&handle)
            .is_ok_and(|status| status.status == DetachedSessionState::Finished)
    }));
    assert!(!Path::new(&config).exists());
    assert!(!native.join("rules").exists());
    assert!(!Path::new(&config).parent().unwrap().exists());
    let mut resumed = target.attach_detached(&handle, 0).unwrap().unwrap();
    assert_eq!(resumed.status.status, DetachedSessionState::Finished);
    let mut output = String::new();
    resumed.output.read_to_string(&mut output).unwrap();
    assert!(!output.contains("private startup instruction"));
    let events: Vec<Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "velune_detached_input")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "velune_detached_replay_complete")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "result")
            .count(),
        1
    );
    assert_eq!(
        events.last().unwrap(),
        &json!({"type":"velune_detached_exit", "exit_code":0})
    );
    assert_eq!(*resumed.stderr.lock().unwrap(), b"guest diagnostic\n");
    drop(resumed);
    assert_eq!(
        target.inspect_detached(&handle).unwrap().status,
        DetachedSessionState::Finished
    );
    assert_eq!(
        target.terminate_detached(&handle).unwrap().status,
        DetachedSessionState::Terminated
    );
}

#[test]
fn detached_cage_ssh_requires_guest_ack_and_stops_only_the_matching_owner() {
    use super::DetachedSessionState;

    let root = TempRoot::new("bootstrap-cage-detached");
    let target = ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(ssh_fixture(&root, GUEST_SSH)));
    let guest_dir = root.dir("supervisors");
    let mut launch = target.python();
    launch.args(["-c", "import time; time.sleep(60)"]);
    let connection = target
        .launch_detached(
            launch,
            None,
            &Default::default(),
            "cage-session",
            "turn",
            Some(&guest_dir),
        )
        .unwrap();
    let handle = connection.handle.clone();
    let mut stale = handle.clone();
    stale.guest_id = "stale-owner".into();
    assert_eq!(
        target.terminate_detached(&stale).unwrap_err().code(),
        "stale"
    );
    assert_eq!(
        target.inspect_detached(&handle).unwrap().status,
        DetachedSessionState::Running
    );
    drop(connection);
    let resumed = target.attach_detached(&handle, 0).unwrap().unwrap();
    assert_eq!(resumed.status.status, DetachedSessionState::Running);
    assert_eq!(
        target.terminate_detached(&handle).unwrap().status,
        DetachedSessionState::Terminated
    );
    drop(resumed);

    let fake_root = TempRoot::new("bootstrap-cage-invalid-ack");
    let program_len = super::super::bootstrap::PROGRAM.len();
    let fake_script = format!(
        "#!/bin/sh\nexec python3 -c 'import sys; s = sys.stdin.buffer; s.read({program_len}); s.read(int(s.readline())); print(\"banner only\")'\n"
    );
    let fake =
        ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(ssh_fixture(&fake_root, &fake_script)));
    let result = fake.launch_detached(
        fake.python(),
        None,
        &Default::default(),
        "cage-session",
        "turn",
        Some(&guest_dir),
    );
    assert_eq!(result.err().unwrap().code(), "protocol");
}

#[test]
fn cage_claude_shared_projects_do_not_authorize_switching_the_configured_account() {
    let root = TempRoot::new("cage-shared-login");
    let home = root.path().canonicalize().unwrap();
    let shared = root.dir(".claude/projects");
    let account = root.dir(".local/share/workbench/claude-accounts/abc123/config");
    std::os::unix::fs::symlink(&shared, account.join("projects")).unwrap();
    let binary = root.executable("cage", r#"#!/bin/sh
set -eu
export HOME=$(cd "$(dirname "$0")" && pwd -P)
case "$*" in
    'agent capabilities') echo '{"protocol":1,"status":"completed","data":{"operations":[{"name":"claude-accounts.get","mutates":false}]}}' ;;
    'agent call claude-accounts.get') echo '{"protocol":1,"status":"completed","data":{"accounts":[{"enabled":true,"source":"managed","profile_id":"abc123"}]}}' ;;
    'run --workdir / python3 -c '*) shift 3; exec "$@" ;;
    *) exit 64 ;;
esac
"#);
    let target = ExecutionTarget::ClaudeCageLocal(LocalCageTarget { binary });
    let probe = |config: &Path| {
        let mut launch = target.python();
        launch
            .args([
                "-c",
                "import os;print(os.getenv('CLAUDE_CONFIG_DIR','default'))",
            ])
            .env("CLAUDE_CONFIG_DIR", config);
        let crate::execution::InteractiveCommand::Process(prepared) = target
            .prepare_claude(launch, None, &Default::default())
            .unwrap()
        else {
            panic!("Cage uses the bootstrap process")
        };
        prepared
            .output(None, &ProbeBudget::new(Duration::from_secs(8)))
            .map(|bytes| String::from_utf8(bytes).unwrap().trim().to_owned())
    };
    assert_eq!(probe(&home.join(".claude")).unwrap(), "default");
    assert_eq!(probe(&account).unwrap(), account.to_str().unwrap());
}

#[test]
fn environment_identity_converges_across_paths_and_rejects_stale_corrections() {
    let root = TempRoot::new("environment-identity");
    let home = root.dir("home");
    let state = home.join(".velune");
    let guest = GUEST_SSH.replace(
        "exec /bin/sh",
        &format!("export HOME='{}'\nexec /bin/sh", home.display()),
    );
    let ssh = ExecutionTarget::Ssh(ssh_fixture(&root, &guest));
    let local = ExecutionTarget::Local;
    let budget = ProbeBudget::new(Duration::from_secs(10));
    let id = thread::scope(|scope| {
        let first = scope.spawn(|| ssh.environment_identity(&state, None, &budget).unwrap());
        let second = local.environment_identity(&state, None, &budget).unwrap();
        assert_eq!(first.join().unwrap(), second);
        second
    });
    let clone = root.dir("clone/.velune");
    std::fs::copy(state.join("environment-id"), clone.join("environment-id")).unwrap();
    let fresh = local
        .environment_identity(&clone, Some((&id, None)), &budget)
        .unwrap();
    assert_ne!(id, fresh);
    assert_eq!(
        ssh.environment_identity(&state, Some((&id, Some(&fresh))), &budget)
            .unwrap(),
        fresh
    );
    assert!(
        local
            .environment_identity(&state, Some((&id, None)), &budget)
            .is_err()
    );
    assert!(
        ssh.environment_identity(&state, Some((&id, None)), &budget)
            .is_err()
    );
    assert!(
        local
            .environment_identity(&state, Some((&fresh, Some("wrong"))), &budget)
            .is_err()
    );
    assert_eq!(
        local.environment_identity(&state, None, &budget).unwrap(),
        fresh
    );
}
