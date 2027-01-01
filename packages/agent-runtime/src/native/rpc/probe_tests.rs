use super::*;
use crate::probe::ProbeBudget;
use crossbeam_channel::bounded;

#[test]
fn late_reader_can_collect_ready_output_but_cannot_wait_past_deadline() {
    let (sender, receiver) = bounded(1);
    let budget = ProbeBudget::new(Duration::ZERO);
    sender.send(b"version").unwrap();
    assert_eq!(
        receive_probe_output(&receiver, &budget, "synthetic output").unwrap(),
        b"version"
    );
    assert_eq!(
        receive_probe_output(&receiver, &budget, "synthetic output")
            .unwrap_err()
            .code(),
        "timeout"
    );
    sender.send(b"version").unwrap();
    budget.cancel();
    assert_eq!(
        receive_probe_output(&receiver, &budget, "synthetic output")
            .unwrap_err()
            .code(),
        "cancelled"
    );
}

#[test]
fn cancelled_probe_does_not_spawn_and_steps_share_the_deadline() {
    let cancelled = ProbeBudget::new(Duration::from_secs(2));
    cancelled.cancel();
    let error = bounded_process_with_budget(
        velune_process::command("/synthetic/must-not-spawn"),
        None,
        1024,
        &cancelled,
    )
    .unwrap_err();
    assert_eq!(error.code(), "cancelled");
    let (_sender, receiver) = bounded::<()>(1);
    assert_eq!(
        receive_probe_output(&receiver, &cancelled, "synthetic output")
            .unwrap_err()
            .code(),
        "cancelled",
        "EOF draining must share cancellation too"
    );

    let budget = ProbeBudget::new(Duration::from_millis(500));
    let mut first = velune_process::command("python3");
    first.args(["-c", "import time; time.sleep(0.15); print('first')"]);
    assert_eq!(
        bounded_process_with_budget(first, None, 1024, &budget).unwrap(),
        b"first\n"
    );
    let mut second = velune_process::command("python3");
    second.args(["-c", "import time; time.sleep(0.4)"]);
    assert_eq!(
        bounded_process_with_budget(second, None, 1024, &budget)
            .unwrap_err()
            .code(),
        "timeout",
        "the second step must not receive a fresh timeout"
    );
}
