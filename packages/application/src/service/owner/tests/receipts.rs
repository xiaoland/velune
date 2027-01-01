use super::*;
use velune_application_api::{
    AgentRuntime, EnvironmentAuth, RuntimeEnvironmentSpec, WorkspaceCommandRequest,
};

#[test]
#[ignore = "Eval 采样探测、认证读取、运行命令和附件上传的 owner 步骤"]
fn async_io_receipts_eval() {
    const SAMPLES: usize = 20;
    const UPLOAD_BYTES: usize = 4 * 1024 * 1024;
    const CLOUD: &str = "fixture-cloud";
    let root = TempRoot::new("async-io-receipts");
    let app = crate::service::ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("io-eval".into());
    let execute = |command| app.execute(view.clone(), command).unwrap();
    execute(Command::UpsertAgentRuntime {
        runtime: AgentRuntime {
            id: CLOUD.into(),
            name: "Synthetic Cloudflare".into(),
            spec: RuntimeEnvironmentSpec::CloudflareSandbox {
                endpoint_url: "http://127.0.0.1:1".into(),
                sandbox_id: "fixture".into(),
                managed_home_root: None,
                remote_resources_directory: None,
            },
            environment_settings: Default::default(),
            built_in: false,
            enabled: true,
        },
    });
    let (send_step, steps) = mpsc::channel();
    app.sender
        .send(Job::McpContinuation(Box::new(move |_| {
            EVAL_STEPS.replace(Some(send_step));
        })))
        .unwrap();
    let local = crate::config::LOCAL_RUNTIME_ID;
    let mut totals = std::collections::BTreeMap::<_, Vec<_>>::new();
    for _ in 0..SAMPLES {
        let commands = [
            ("auth_list", Command::ListAgentRuntimes),
            (
                "auth_read",
                Command::ReadAgentRuntime {
                    runtime_id: CLOUD.into(),
                },
            ),
            (
                "probe",
                Command::ProbeAgentRuntime {
                    runtime_id: local.into(),
                },
            ),
            (
                "runtime_command",
                Command::RunRuntimeCommand {
                    request: WorkspaceCommandRequest {
                        workspace_id: None,
                        runtime_id: local.into(),
                        runtime_path: Some(root.to_string_lossy().into_owned()),
                        argv: vec!["/bin/echo".into(), "fixture".into()],
                        environment: Default::default(),
                        timeout_ms: Some(30_000),
                        stdin: None,
                    },
                },
            ),
            (
                "attachment",
                Command::UploadAttachment {
                    name: "fixture.bin".into(),
                    bytes: vec![b'x'; UPLOAD_BYTES],
                },
            ),
        ];
        for (label, command) in commands {
            let started = Instant::now();
            let result = execute(command);
            totals.entry(label).or_default().push(started.elapsed());
            match result {
                Response::ListAgentRuntimes(runtimes) => {
                    assert!(runtimes.iter().any(|runtime| runtime.id == CLOUD));
                }
                Response::ReadAgentRuntime(view) => {
                    assert_eq!(view.auth, EnvironmentAuth::Missing);
                }
                Response::ProbeAgentRuntime(report) => assert_eq!(report.runtime_id, local),
                Response::RuntimeCommand(output) => assert_eq!(output.stdout, "fixture\n"),
                Response::UploadAttachment(upload) => assert_eq!(upload.bytes, UPLOAD_BYTES as u64),
                _ => panic!("unexpected receipt for {label}"),
            }
        }
    }
    app.shutdown_impact().unwrap();
    let mut captures = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (kind, elapsed) in steps.try_iter() {
        if totals.contains_key(kind) {
            captures.entry(kind).or_default().push(elapsed);
        }
    }
    for (case, mut total) in totals {
        let mut capture = captures.remove(case).unwrap();
        assert_eq!(capture.len(), SAMPLES);
        report_samples(
            "async_io_receipts_eval",
            &format!("{case}_owner"),
            0,
            &mut capture,
        );
        report_samples(
            "async_io_receipts_eval",
            &format!("{case}_total"),
            0,
            &mut total,
        );
        assert!(capture[18] < Duration::from_millis(50));
    }
    app.close(false).unwrap();
}
