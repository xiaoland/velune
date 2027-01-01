use std::process::{Command, Stdio};
use velune_ai::NativeErrorKind as Error;
use velune_process::GroupedChild;

pub(super) fn spawn(command: Command) -> Result<GroupedChild, Error> {
    let mut command = tokio::process::Command::from(command);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    GroupedChild::spawn(&mut command).map_err(|_| Error::Transport)
}

#[cfg(all(test, unix))]
mod tests {
    use super::spawn;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    #[tokio::test]
    async fn dropping_child_tree_closes_worker_stdout() {
        let mut command = velune_process::command("/bin/sh");
        command.args(["-c", "/bin/sleep 30 & printf 'started\\n'; wait"]);
        let mut tree = spawn(command).unwrap();
        let mut stdout = BufReader::new(tree.take_stdout().unwrap());
        let mut ready = String::new();
        tokio::time::timeout(Duration::from_secs(2), stdout.read_line(&mut ready))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready, "started\n");

        drop(tree);
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), stdout.read_to_end(&mut rest))
            .await
            .expect("ACP worker survived process tree cancellation")
            .unwrap();
    }
}
