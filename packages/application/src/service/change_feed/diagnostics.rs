use super::*;

impl WatchFeed {
    pub(in crate::service) fn diagnostic_work(&self) -> (usize, Option<(&str, &str)>) {
        let single = if self.files.len() == 1 {
            self.files
                .keys()
                .next()
                .map(|(_, runtime, id)| (runtime.as_str(), id.as_str()))
        } else {
            None
        };
        (self.files.len() + self.lists.len(), single)
    }

    pub(super) fn diagnostic_targets(&self) -> String {
        let targets: Vec<_> = self
            .files
            .keys()
            .take(8)
            .map(|(_, runtime, id)| (runtime, velune_telemetry::diagnostic_id(id)))
            .collect();
        serde_json::to_string(&targets).expect("serialize diagnostic targets")
    }
}
