use super::*;
use crate::execution::{ClaudeCageTarget, CloudflareSandboxTarget, LocalCageTarget, SshTarget};
#[cfg(unix)]
use std::fs;
use std::path::PathBuf;
use velune_test_support::TempRoot;

fn budget() -> ProbeBudget {
    ProbeBudget::new(Duration::from_secs(60))
}

fn ssh(binary: PathBuf) -> SshTarget {
    SshTarget {
        binary,
        destination: "mock".into(),
        port: None,
    }
}

fn directory(path: &str) -> WorkspaceProvisionRequest {
    WorkspaceProvisionRequest::CreateDirectory {
        name: None,
        runtime_path: path.into(),
    }
}

fn clone_request(repo: &str, branch: Option<&str>, target: &str) -> WorkspaceProvisionRequest {
    WorkspaceProvisionRequest::GitClone {
        name: None,
        repo_url: repo.into(),
        target_path: target.into(),
        git_ref: branch.map(str::to_owned),
    }
}

#[test]
fn capabilities_distinguish_inventory_from_directory_access() {
    use WorkspaceProvisionMode::*;
    use WorkspaceRemoveEffect::*;
    let bin = std::env::current_exe().unwrap();
    let ssh = ssh(bin.clone());
    let mut cage = ClaudeCageTarget::new(ssh.clone());
    let ssh_only = ExecutionTarget::ClaudeCage(cage.clone());
    cage.cage_binary = Some(bin.clone());
    let cli = ExecutionTarget::ClaudeCage(cage.clone());
    cage.profile_or_instance = Some("other".into());
    let remote = vec![CreateDirectory, GitClone];
    for (target, list, modes, mount, effect) in [
        (
            ExecutionTarget::Local,
            false,
            vec![CreateDirectory],
            false,
            Unsupported,
        ),
        (
            ExecutionTarget::Ssh(ssh),
            false,
            remote.clone(),
            false,
            UnbindKeepHostFiles,
        ),
        (ssh_only, false, remote.clone(), false, Unsupported),
        (
            ExecutionTarget::ClaudeCage(cage),
            false,
            remote.clone(),
            false,
            Unsupported,
        ),
        (cli, true, vec![HostMount], true, UnbindKeepHostFiles),
        (
            ExecutionTarget::ClaudeCageLocal(LocalCageTarget { binary: bin }),
            true,
            vec![HostMount],
            true,
            UnbindKeepHostFiles,
        ),
        (
            ExecutionTarget::CloudflareSandbox(CloudflareSandboxTarget::new("".into(), "".into())),
            true,
            remote,
            false,
            Unsupported,
        ),
    ] {
        assert_eq!(
            target.workspace_capabilities(),
            RuntimeWorkspaceCapabilities {
                can_list: list,
                provision_modes: modes,
                can_remove: mount,
                can_edit: mount,
                can_refresh: mount,
                remove_effect: effect
            }
        );
        if !list {
            assert!(target.list_workspaces(&budget()).unwrap().is_empty());
        }
        if !mount {
            assert_eq!(
                target
                    .remove_workspace("/work", &budget())
                    .unwrap_err()
                    .code(),
                "unsupported_workspace_operation"
            );
            assert_eq!(
                target
                    .refresh_workspace(None, &budget())
                    .unwrap_err()
                    .code(),
                "unsupported_workspace_operation"
            );
        }
    }
}

#[test]
fn local_directory_is_host_direct_and_cancellation_precedes_creation() {
    let root = TempRoot::new("workspace");
    let path = root.join("new/project");
    let dir = directory(path.to_str().unwrap());
    let cancelled = budget();
    cancelled.cancel();
    assert_eq!(
        ExecutionTarget::Local
            .provision_workspace(&dir, &cancelled)
            .unwrap_err()
            .code(),
        "cancelled"
    );
    assert!(!path.exists());
    let WorkspaceProvisionOutcome::Provisioned(w) = ExecutionTarget::Local
        .provision_workspace(&dir, &budget())
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(w.exchange_mode, WorkspaceExchangeMode::HostDirect);
    assert_eq!(w.name, "project");
    assert_eq!(w.roots[0].host_path.as_deref(), path.to_str());
    assert!(path.is_dir());
    assert!(
        ExecutionTarget::Local
            .provision_workspace(&directory("relative"), &budget())
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn cage_projects_and_mutations_use_protocol_one_and_stdin() {
    let temp = TempRoot::new("workspace-cage");
    let binary = temp.executable(
        "cage",
        r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
root = Path(__file__).parent
args = sys.argv[1:]
projects = json.loads((root/'projects').read_text())
data = {}
extra = {}
status = 'completed'
exit_code = 0
if args == ['agent','capabilities']:
    data['operations'] = [] if (root/'missing').exists() else [
        dict(name='project.' + verb, mutates=True) for verb in ('save','remove','refresh')]
elif args == ['agent','request','GET','/api/mobile/cli/projects']:
    if (root/'unreadable').exists(): sys.exit(1)
    if (root/'fallback').exists(): sys.exit(1)
    data = dict(http_status=200, content_type='application/json',
                body=dict(host='example.test', projects=projects, ready=True, shared_sessions=True))
elif args == ['agent','call','status']:
    if (root/'unreadable').exists(): sys.exit(1)
    assert (root/'fallback').exists()
    data['projects'] = [folder for p in projects for folder in p['folders']]
    data['project_groups'] = [dict(workspace=p['path'], name=p['name'], folders=p['folders'])
                              for p in projects]
else:
    assert args[:2] == ['agent','call'] and args[3:] == ['--input','-']
    with (root/'mutations').open('a') as log: print(args[2], file=log)
    body = json.load(sys.stdin)
    if args[2] == 'project.save':
        if (root/'approval').exists():
            mode = (root/'approval').read_text()
            if mode == 'exit': sys.exit(3)
            if mode == 'status': status = 'user_action_required'
            if mode == 'payload': data['approval'] = {'required':True}
        else:
            if projects: assert body['workspace'] == projects[0]['path']
            else: assert 'workspace' not in body
            folders = [os.path.realpath(folder) for folder in body['folders']]
            projects = [dict(path=folders[0], name=body['name'], folders=folders)]
            data = dict(workspace=folders[0], name=body['name'], folders=folders)
    elif args[2] == 'project.remove':
        assert body == dict(workspace=projects[0]['path'])
        data = dict(workspace='/active-project')
        projects = []
    else:
        assert args[2] == 'project.refresh' and body == {}
        data = dict(refreshed=True)
    (root/'projects').write_text(json.dumps(projects))
print(json.dumps(dict(protocol=1,version='0.2.2',status=status,data=data,**extra)))
"#,
    );
    temp.write("projects", "[]");
    let target = ExecutionTarget::ClaudeCageLocal(LocalCageTarget { binary });
    let mount = |paths: &[&str], id: Option<&str>| WorkspaceProvisionRequest::HostMount {
        name: Some("multi".into()),
        host_paths: paths.iter().map(|s| s.to_string()).collect(),
        existing_workspace_id: id.map(str::to_string),
    };
    for paths in [vec![], vec!["relative"], vec!["/bad\0path"]] {
        assert!(
            target
                .provision_workspace(&mount(&paths, None), &budget())
                .is_err()
        );
    }
    assert!(!temp.join("mutations").exists());
    let canonical = temp.dir("canonical root").canonicalize().unwrap();
    let alias = temp.join("alias root");
    std::os::unix::fs::symlink(&canonical, &alias).unwrap();
    let second = temp.dir("second root").canonicalize().unwrap();
    let canonical = canonical.to_str().unwrap();
    let alias = alias.to_str().unwrap();
    let second = second.to_str().unwrap();
    for edit in [false, true] {
        let (paths, expected) = if edit {
            (vec![alias, second], vec![canonical, second])
        } else {
            (vec![alias], vec![canonical])
        };
        let outcome = target
            .provision_workspace(&mount(&paths, edit.then_some(canonical)), &budget())
            .unwrap();
        let WorkspaceProvisionOutcome::Provisioned(w) = outcome else {
            panic!()
        };
        assert_eq!(w.id, canonical);
        assert_eq!(w.name, "multi");
        assert_eq!(w.exchange_mode, WorkspaceExchangeMode::HostMount);
        assert!(w.can_remove && w.can_refresh);
        assert_eq!(
            w.roots,
            expected.iter().map(|p| root(p, true)).collect::<Vec<_>>()
        );
    }
    let mobile = target.list_workspaces(&budget()).unwrap();
    let before = fs::read(temp.join("mutations")).unwrap();
    assert_eq!(
        target
            .provision_workspace(&mount(&[second], Some(canonical)), &budget())
            .unwrap_err()
            .code(),
        "invalid_input"
    );
    assert_eq!(fs::read(temp.join("mutations")).unwrap(), before);
    temp.write("unreadable", "");
    let pending = target
        .provision_workspace(&mount(&[alias, second], Some(canonical)), &budget())
        .unwrap();
    let WorkspaceProvisionOutcome::SavedPendingRead {
        expected_workspace, ..
    } = pending
    else {
        panic!("the save acknowledgment must survive a later inventory failure");
    };
    fs::remove_file(temp.join("unreadable")).unwrap();
    assert_eq!(
        target.list_workspaces(&budget()).unwrap(),
        [expected_workspace]
    );
    temp.write("fallback", "");
    assert_eq!(target.list_workspaces(&budget()).unwrap(), mobile);
    for mode in ["exit", "status", "payload"] {
        temp.write("approval", mode);
        assert!(matches!(
            target
                .provision_workspace(&mount(&[canonical], Some(canonical)), &budget())
                .unwrap(),
            WorkspaceProvisionOutcome::ApprovalRequired { .. }
        ));
    }
    target
        .refresh_workspace(Some(canonical), &budget())
        .unwrap();
    target.remove_workspace(canonical, &budget()).unwrap();
    assert!(target.list_workspaces(&budget()).unwrap().is_empty());
    temp.write("missing", "");
    let before = fs::read(temp.join("mutations")).unwrap();
    assert_eq!(
        target
            .provision_workspace(&mount(&[canonical], None), &budget())
            .unwrap_err()
            .code(),
        "unsupported_workspace_operation"
    );
    assert_eq!(
        target
            .remove_workspace(canonical, &budget())
            .unwrap_err()
            .code(),
        "unsupported_workspace_operation"
    );
    assert_eq!(
        target
            .refresh_workspace(None, &budget())
            .unwrap_err()
            .code(),
        "unsupported_workspace_operation"
    );
    assert_eq!(fs::read(temp.join("mutations")).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn ssh_workspace_uses_bootstrap_with_structured_git_and_guest_timeout() {
    let temp = TempRoot::new("workspace-ssh");
    let binary = temp.executable(
        "ssh",
        r#"#!/usr/bin/env python3
import json, os, subprocess, sys
from pathlib import Path
os.environ['PATH'] = str(Path(__file__).parent) + ':' + os.environ['PATH']
frame = sys.stdin.buffer.read()
request = json.loads(frame.rsplit(b'\n', 1)[1])
if request['operation'] == 'launch':
    assert 15000 < request['timeout_ms'] <= 60000
sys.exit(subprocess.run(['/bin/sh', '-c', sys.argv[-1]], input=frame).returncode)
"#,
    );
    temp.executable("git",r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
Path(__file__).with_name('args').write_text(json.dumps([sys.argv[1:], os.environ['GIT_TERMINAL_PROMPT']]))
"#);
    let target = ExecutionTarget::Ssh(ssh(binary));
    let dir = temp.join("dir/with space");
    let path = dir.to_str().unwrap();
    for (url, branch, target_path) in [
        ("--upload-pack=no", None, path),
        ("file:///private", None, path),
        ("https://x/a b", None, path),
        ("git@h::p", None, path),
        ("https://x/p", Some("-x"), path),
        ("https://x/p", Some("a\nb"), path),
        ("https://x/p", None, "C:\\bad"),
    ] {
        assert!(
            target
                .provision_workspace(&clone_request(url, branch, target_path), &budget())
                .is_err()
        );
    }
    assert!(!temp.join("args").exists());
    target
        .provision_workspace(&directory(path), &budget())
        .unwrap();
    assert!(dir.is_dir());
    let repo = "git@example.org:team/repo.git";
    let WorkspaceProvisionOutcome::Provisioned(w) = target
        .provision_workspace(&clone_request(repo, Some("release/v1"), path), &budget())
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(w.exchange_mode, WorkspaceExchangeMode::GitClone);
    assert!(w.roots[0].host_path.is_none());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(temp.join("args")).unwrap()).unwrap(),
        json!([["clone", "--branch", "release/v1", "--", repo, path], "0"])
    );
}

#[cfg(unix)]
#[test]
fn sandbox_listing_only_sees_immediate_physical_directories() {
    let temp = TempRoot::new("workspace-list");
    temp.dir("a/nested");
    temp.dir("folder ' b");
    temp.write("file", "");
    std::os::unix::fs::symlink(temp.join("a"), temp.join("link")).unwrap();
    let mut command = ExecutionTarget::Local.python_helper("list_directories.py", LIST_DIRECTORIES);
    command.command.arg(temp.path());
    let bytes = ExecutionTarget::Local
        .probe_output(command, None, None, &budget())
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Vec<String>>(&bytes).unwrap(),
        ["a", "folder ' b"]
    );
}
