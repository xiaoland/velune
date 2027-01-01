use super::*;
use command_groups::Authentication;

impl Application {
    pub(super) fn dispatch_authentication(
        &mut self,
        command: Authentication,
    ) -> Result<Response, Error> {
        Ok(match command {
            Authentication::ReplyRuntimeInteraction {
                runtime_id,
                conversation_id,
                interaction_id,
                reply,
            } => Response::ReplyRuntimeInteraction(
                self.runtime
                    .serve_live_control(Focus::Conversation(conversation_id.clone()), |core| {
                        core.reply_runtime_interaction(&runtime_id, &interaction_id, reply)
                    })?,
            ),
            Authentication::InspectAuthentication {
                gateway_id,
                provider_id,
            } => Response::InspectAuthentication(self.allowed_during_login(|core| {
                core.authentication_inspect(gateway_id, provider_id)
            })?),
            Authentication::StartAuthentication {
                gateway_id,
                provider_id,
            } => {
                Response::StartAuthentication(self.allowed_during_login(|core| {
                    core.authentication_start(gateway_id, provider_id)
                })?)
            }
            Authentication::LogoutAuthentication {
                gateway_id,
                provider_id,
            } => Response::LogoutAuthentication(self.allowed_during_login(|core| {
                core.authentication_logout(gateway_id, provider_id)
            })?),
            Authentication::PollAuthentication => Response::PollAuthentication(
                self.allowed_during_login(|core| core.authentication_poll())?,
            ),
            Authentication::ReplyAuthentication { prompt_id, value } => {
                Response::ReplyAuthentication(
                    self.allowed_during_login(|core| core.authentication_reply(prompt_id, value))?,
                )
            }
            Authentication::CancelAuthentication => Response::CancelAuthentication(
                self.allowed_during_login(|core| core.authentication_cancel())?,
            ),
            Authentication::InspectRuntimeAuthentication { runtime_id } => {
                Response::InspectRuntimeAuthentication(
                    self.allowed_during_login(|core| {
                        core.inspect_runtime_authentication(runtime_id)
                    })?,
                )
            }
            Authentication::StartRuntimeAuthentication { runtime_id } => {
                Response::StartRuntimeAuthentication(
                    self.allowed_during_login(|core| {
                        core.start_runtime_authentication(runtime_id)
                    })?,
                )
            }
            Authentication::PollRuntimeAuthentication { runtime_id } => {
                Response::PollRuntimeAuthentication(
                    self.allowed_during_login(|core| core.poll_runtime_authentication(runtime_id))?,
                )
            }
            Authentication::CancelRuntimeAuthentication { runtime_id } => {
                self.allowed_during_login(|core| core.cancel_runtime_authentication(runtime_id))?;
                Response::CancelRuntimeAuthentication
            }
            Authentication::LogoutRuntimeAuthentication { runtime_id } => {
                Response::LogoutRuntimeAuthentication(
                    self.allowed_during_login(|core| {
                        core.logout_runtime_authentication(runtime_id)
                    })?,
                )
            }
            Authentication::FetchPublicModelCatalog => {
                Response::FetchPublicModelCatalog(crate::model_catalog::fetch_models_dev()?)
            }
        })
    }
}
