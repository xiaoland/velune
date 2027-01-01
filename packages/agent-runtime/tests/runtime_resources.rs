#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use velune_agent_runtime::{
    execution::{
        CloudflareSandboxTarget, ExecutionTarget, LocalCageTarget, RuntimeEnvironmentSettings,
        SshTarget, install_resources,
    },
    probe::ProbeBudget,
};

fn input(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("missing isolated fixture input {name}"))
}

fn run(target: &ExecutionTarget, command: &str, args: &[&str]) -> String {
    let mut process = velune_process::command(command);
    process.args(args).env("HOME", "/tmp");
    let output = target
        .probe_output_with_settings(
            process,
            None,
            None,
            &RuntimeEnvironmentSettings::default(),
            &ProbeBudget::new(Duration::from_secs(12)),
        )
        .unwrap_or_else(|error| panic!("fixture {command}: {error}"));
    String::from_utf8(output).unwrap().trim().into()
}

struct RemoteDirectory<'a> {
    target: &'a ExecutionTarget,
    path: PathBuf,
}

impl Drop for RemoteDirectory<'_> {
    fn drop(&mut self) {
        let outcome = self.target.remove_dir_all(&self.path);
        if !std::thread::panicking() {
            outcome.expect("remove owned remote fixture");
        }
    }
}

#[test]
#[ignore = "requires isolated SSH, Cage or Cloudflare fixture endpoints"]
fn install_cohub_resource_tree() {
    let transport = input("VELUNE_RESOURCE_TRANSPORT");
    let target = match transport.as_str() {
        "ssh" => ExecutionTarget::Ssh(SshTarget {
            binary: "/usr/bin/ssh".into(),
            destination: input("VELUNE_RESOURCE_SSH_DESTINATION"),
            port: None,
        }),
        "cage" => ExecutionTarget::ClaudeCageLocal(LocalCageTarget {
            binary: input("VELUNE_RESOURCE_CAGE_CLI").into(),
        }),
        "cloudflare" => ExecutionTarget::CloudflareSandbox(
            CloudflareSandboxTarget::new(
                input("VELUNE_RESOURCE_SANDBOX_ENDPOINT"),
                input("VELUNE_RESOURCE_SANDBOX_ID"),
            )
            .with_auth_token(Some(input("VELUNE_RESOURCE_SANDBOX_TOKEN"))),
        ),
        _ => panic!("unsupported fixture transport"),
    };

    let generated = run(&target, "mktemp", &["-d", "/tmp/velune-sdk.XXXXXXXX"]);
    assert!(generated.starts_with("/tmp/velune-sdk.") && !generated[16..].contains('/'));
    let owned = RemoteDirectory {
        target: &target,
        path: generated.into(),
    };
    let destination = owned.path.join("resources");
    let local = PathBuf::from(input("VELUNE_RESOURCE_SOURCE"));
    let check = "import hashlib,pathlib,sys
base = pathlib.Path(sys.argv[1])
paths = sorted(p.relative_to(base).as_posix() for p in base.rglob('*') if p.is_file())
digest = hashlib.sha256()
for p in paths:
    digest.update(p.encode() + b'\\0' + hashlib.sha256((base / p).read_bytes()).digest())
print(len(paths), digest.hexdigest())";
    let identity = |target: &ExecutionTarget, path: &Path| {
        run(target, "python3", &["-c", check, path.to_str().unwrap()])
    };
    let expect = identity(&ExecutionTarget::Local, &local);
    if let Some(previous) = std::env::var_os("VELUNE_RESOURCE_PREVIOUS") {
        install_resources(&target, Path::new(&previous), &destination).unwrap();
    }
    let timer = Instant::now();
    install_resources(&target, &local, &destination).unwrap();
    let elapsed = timer.elapsed();
    assert_eq!(
        identity(&target, &destination),
        expect,
        "remote resource digest"
    );
    println!(
        "{transport} install_seconds={:.3} resource_tree={expect}",
        elapsed.as_secs_f64()
    );
}
