use super::*;
use velune_application_api::command_groups::{self, Group};
mod activity;
mod analytics;
mod authentication;
mod browser;
mod composer;
mod conversations;
mod discovery;
mod files;
mod lifecycle;
mod observation;
mod preferences;
mod providers;
mod reports;
mod resources;
mod runtimes;
mod turns;
mod workspaces;

impl Application {
    pub(super) fn dispatch_command(
        &mut self,
        command: Command,
        view: &ClientViewId,
        files: Option<StagedAttachments>,
    ) -> Result<Response, Error> {
        match command.into_group() {
            Group::Composer(command) => self.dispatch_composer(command, view),
            Group::Lifecycle(command) => self.dispatch_lifecycle(command),
            Group::Resources(command) => self.dispatch_resources(command),
            Group::Analytics(command) => self.dispatch_analytics(command),
            Group::Discovery(command) => self.dispatch_discovery(command),
            Group::Preferences(command) => self.dispatch_preferences(command),
            Group::Browser(command) => self.dispatch_browser(command),
            Group::Runtimes(command) => self.dispatch_runtimes(command),
            Group::Conversations(command) => self.dispatch_conversations(command),
            Group::Turns(command) => self.dispatch_turns(command, files),
            Group::Activity(command) => self.dispatch_activity(command),
            Group::Providers(command) => self.dispatch_providers(command),
            Group::Authentication(command) => self.dispatch_authentication(command),
            Group::Files(command) => self.dispatch_files(command, view),
            Group::Reports(command) => self.dispatch_reports(command),
            Group::Workspaces(command) => self.dispatch_workspaces(command),
            Group::Observation(command) => self.dispatch_observation(command),
        }
    }
}
