use super::*;
use crate::execution::bootstrap;
use serde_json::json;
use velune_test_support::TempRoot;

#[test]
fn cage_guest_discovery_refuses_to_start_a_stopped_guest() {
    let root = TempRoot::new("cage-guest-stopped");
    let cage = root.executable(
        "cage",
        format!(
            r#"#!/bin/sh
if [ "$*" = 'agent call status' ]; then
    printf '%s\n' '{{"protocol":1,"status":"completed","data":{{"vm_running":false}}}}'
else
    touch '{}/unexpected-cage-operation'
    exit 1
fi
"#,
            root.path().display(),
        ),
    );
    let target = crate::execution::LocalCageTarget { binary: cage };
    let result = target.python_helper("probe.py", "print(1)", &[]);
    let Err(error) = result else {
        panic!("stopped Cage returned an execution command")
    };
    assert_eq!(error.code(), CAGE_GUEST_UNAVAILABLE);
    assert!(!root.join("unexpected-cage-operation").exists());
}

#[test]
fn cage_guest_ssh_reads_history_without_exposing_the_unmounted_download_directory() {
    let root = TempRoot::new("cage-guest-ssh");
    let share = root.dir("downloads");
    let config = root.write("ssh.config", "");
    let cage = root.executable(
        "cage",
        format!(
            r#"#!/bin/sh
case "$*" in
    'agent call status')
        printf '%s\n' '{}'
        ;;
    "info {}")
        printf '%s\n' 'vm_running=1' 'ssh_host=lima-observed-guest' 'ssh_config={}'
        ;;
    *)
        touch '{}/unexpected-cage-operation'
        printf '%s\n' 'Cage guest is running (code share.unmounted)' >&2
        exit 1
        ;;
esac
"#,
            json!({"protocol":1,"status":"completed","data":{
                "vm_running":true,"environment_directory":share,"environment_identity_directory":share
            }}),
            share.display(),
            config.display(),
            root.path().display(),
        ),
    );
    let ssh = root.executable(
        "ssh",
        format!(
            r#"#!/bin/sh
set -eu
[ "$1" = -F ] && [ "$2" = '{}' ]
[ ! -f '{}/ssh-disconnected' ] || exit 255
for arg do last=$arg; done
SHELL=/bin/sh; export SHELL
exec /bin/sh -c "$last"
"#,
            config.display(),
            root.path().display(),
        ),
    );
    let guest = discover(&cage, &ssh).unwrap().unwrap();
    assert!(!guest.share_mounted);
    let helper = |request: serde_json::Value| {
        bootstrap::prepare_bootstrap(
            guest.python_helper(bootstrap::FILENAME, bootstrap::PROGRAM, &[]),
            &request,
        )
        .unwrap()
        .output(None, &ProbeBudget::new(Duration::from_secs(4)))
    };
    let history = root.write("session.jsonl", "cached guest history");
    assert_eq!(
        helper(json!({"operation":"read","path":history})).unwrap(),
        b"cached guest history"
    );
    for cwd in [root.path(), share.as_path()] {
        let launch = helper(json!({
            "operation":"launch", "argv":["/bin/echo","launched"], "environment":{},
            "interactive":false, "cwd":cwd
        }));
        if cwd == share {
            assert_eq!(
                launch.unwrap_err().code(),
                crate::execution::CAGE_SHARE_REQUIRED
            );
        } else {
            assert_eq!(launch.unwrap(), b"launched\n");
        }
    }
    root.write("ssh-disconnected", "");
    assert_eq!(
        helper(json!({"operation":"read","path":history}))
            .unwrap_err()
            .code(),
        CAGE_SHARE_UNMOUNTED,
    );
    assert!(!root.join("unexpected-cage-operation").exists());
}
