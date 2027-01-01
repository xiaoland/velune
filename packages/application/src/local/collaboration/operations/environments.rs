use super::*;
use crate::local::{runtime_environment::bound_to, workspaces::identify_environment};
use velune_agent_runtime::probe::ProbeBudget;

impl CoreRuntime {
    // Snapshot bindings on the owner. Only the worker may contact SSH, Cage or a sandbox.
    pub(in crate::local::collaboration) fn prepare_environment_paths(
        &self,
        caller: &McpCaller,
        device: &str,
    ) -> Result<LocalCall> {
        caller.device_scope()?;
        let home = self.options.home_directory.clone();
        let mut paths = self
            .list_agent_runtimes()
            .into_iter()
            .map(|path| {
                let agents: Vec<_> = self
                    .agent_harnesses
                    .iter()
                    .filter(|h| bound_to(h, &path.id))
                    .filter_map(|h| self.runtime_instances.iter().find(|r| r.id == h.id))
                    .filter(|r| r.enabled || caller.scope.permits_configuration())
                    .map(|r| self.runtime_fact(caller, device, r, None))
                    .collect();
                let fact = json!({"device_id":device, "connection_id":path.id,
                "name":path.name, "kind":path.spec.kind(), "runtimes":agents});
                (path, fact)
            })
            .collect::<Vec<_>>();
        Ok(LocalCall::EnvironmentPaths(Box::new(move || {
            let budget = ProbeBudget::new(std::time::Duration::from_secs(8));
            // A suspended guest must not prevent other paths from being identified.
            std::thread::scope(|scope| {
                let lanes = paths.len().clamp(1, 4);
                let size = paths.len().div_ceil(lanes);
                for chunk in paths.chunks_mut(size) {
                    scope.spawn(|| {
                        for (path, fact) in chunk {
                            match identify_environment(&home, path, None, &budget) {
                                Ok(id) => fact["environment_id"] = json!(id),
                                Err(_) => fact["status"] = json!("unidentified"),
                            }
                        }
                    });
                }
            });
            Ok(Value::Array(
                paths.into_iter().map(|(_, fact)| fact).collect(),
            ))
        })))
    }
}
