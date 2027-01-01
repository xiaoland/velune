use super::*;

/// The marker belongs to the login account, before an agent-specific HOME is applied.
/// A path, an SSH alias or the node that happens to open it cannot identify it.
impl ExecutionTarget {
    pub fn environment_identity(
        &self,
        local_state: &Path,
        change: Option<(&str, Option<&str>)>,
        budget: &ProbeBudget,
    ) -> Result<String> {
        let mut candidate = [0u8; 16];
        getrandom::fill(&mut candidate).map_err(|_| Error::new("无法分配环境 ID".into()))?;
        let generated = hex(&candidate);
        let (expected, next) = match change {
            Some((old, replacement)) => {
                (Some(valid(old)?), valid(replacement.unwrap_or(&generated))?)
            }
            None => (None, generated.as_str()),
        };
        if budget.finished() {
            return Err(Error::new("识别运行环境超时".into()));
        }
        let id = if self.is_local() {
            local_identity(local_state, expected, next, budget)?
        } else {
            let reply = self.remote_request_with_budget(
                &json!({"operation":"environment_identity","expected":expected,"candidate":next}),
                budget,
            )?;
            serde_json::from_slice::<Option<String>>(&reply)
                .map_err(|_| Error::new("运行环境返回了无效的标识".into()))?
        };
        let id = id.ok_or_else(|| Error::new("环境 ID 已变化，请重新识别后再操作".into()))?;
        valid(&id)?;
        Ok(id)
    }
}

fn valid(id: &str) -> Result<&str> {
    if id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(id)
    } else {
        Err(Error::new("环境 ID 无效".into()))
    }
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::File::open(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(file) => {
            let mut id = String::new();
            file.take(33).read_to_string(&mut id)?;
            Ok(Some(id))
        }
    }
}

fn local_identity(
    root: &Path,
    expected: Option<&str>,
    next: &str,
    budget: &ProbeBudget,
) -> Result<Option<String>> {
    let marker = root.join("environment-id");
    if expected.is_none()
        && let Some(id) = read(&marker)?
    {
        return Ok(Some(id));
    }
    ExecutionTarget::Local.create_dir_all(root)?;
    // The SSH helper takes the same lock. Always reread after taking it so two
    // first connections converge, and a delayed correction cannot undo a newer one.
    let lock = OpenOptions::new()
        .append(true)
        .create(true)
        .open(root.join("environment-id.lock"))?;
    loop {
        if budget.finished() {
            return Err(Error::new("识别运行环境超时".into()));
        }
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(15))
            }
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    let current = read(&marker)?;
    if current.as_deref() != expected {
        return Ok(if expected.is_none() { current } else { None });
    }
    write_local(&marker, next.as_bytes())?;
    Ok(Some(next.into()))
}

#[test]
fn busy_environment_identity_does_not_block_discovery_or_change_the_marker() {
    use velune_test_support::TempRoot;
    let root = TempRoot::new("identity-timeout");
    let state = root.dir(".velune");
    let lock = fs::File::create(state.join("environment-id.lock")).unwrap();
    lock.lock().unwrap();
    let budget = ProbeBudget::new(std::time::Duration::from_millis(50));
    assert!(
        ExecutionTarget::Local
            .environment_identity(&state, None, &budget)
            .is_err()
    );
    assert!(!state.join("environment-id").exists());
}
