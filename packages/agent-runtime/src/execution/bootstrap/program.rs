// The remote side receives one self-contained program, without a package install.
// Keep the local Python entry point in resources/remote_bootstrap.py in lockstep.
pub const PROGRAM: &str = concat!(
    include_str!("../../../resources/remote_bootstrap/launch.py"),
    "\n\n",
    "CLAUDE_WAKEUP_POLICY = ",
    include_str!("../../../resources/remote_bootstrap/claude_wakeup_policy.json"),
    "\n",
    include_str!("../../../resources/remote_bootstrap/supervisor.py"),
    "\n\n",
    include_str!("../../../resources/remote_bootstrap/repository.py"),
    "\n\n",
    include_str!("../../../resources/remote_bootstrap/main.py"),
);
