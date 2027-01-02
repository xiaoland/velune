use super::*;
#[allow(
    clippy::single_component_path_imports,
    reason = "the shared sequence below resolves the crate through super"
)]
use velune_telemetry;

#[path = "../../../telemetry/src/problems/sequence.rs"]
mod sequence;

#[test]
fn binding_problem_sequence_survives_reopening() {
    let root = velune_test_support::TempRoot::new("problem-journal");
    let open = || {
        VeluneTelemetry::open(BindingTelemetryOptions {
            home_directory: root.to_string_lossy().into_owned(),
            platform: "ios".into(),
            version: "0.0.0".into(),
            development_profile: None,
            run_id: None,
            local_logs: true,
        })
        .unwrap()
    };
    let mut telemetry = open();
    sequence::run(|event| match event {
        Some(event) => telemetry
            .apply_problem_event("scope".into(), event)
            .unwrap(),
        None => {
            telemetry.shutdown().unwrap();
            telemetry = open();
            telemetry.problem_records("scope".into()).unwrap()
        }
    });
}
