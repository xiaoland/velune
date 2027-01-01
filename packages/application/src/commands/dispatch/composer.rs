use super::*;
use command_groups::Composer;

impl Application {
    pub(super) fn dispatch_composer(
        &mut self,
        command: Composer,
        view: &ClientViewId,
    ) -> Result<Response, Error> {
        Ok(match command {
            Composer::ReadComposerOwner => Response::ReadComposerOwner(self.composer.owner_id()),
            Composer::ReadComposerTarget { context } => {
                Response::ReadComposerTarget(self.composer.target(&context))
            }
            Composer::ReadComposerTargetIdentity { request } => {
                Response::ReadComposerTargetIdentity(
                    self.with_composer_target(request, CoreRuntime::composer_target_identity)?,
                )
            }
            Composer::ReadComposerTargetBasis { request, choices } => {
                Response::ReadComposerTargetBasis(
                    self.with_composer_target(request, |core, request, owner| {
                        core.composer_target_basis(request, owner, choices)
                    })?,
                )
            }
            Composer::ManageComposerInputs { operation } => {
                Response::ManageComposerInputs(self.composer.update(operation, &view.0)?)
            }
            Composer::UploadComposerAttachment { name, bytes } => {
                Response::UploadComposerAttachment(self.composer.upload(name, bytes)?)
            }
            Composer::DeclareOversizedComposerAttachment { name, bytes } => {
                Response::UploadComposerAttachment(self.composer.declare_oversized(name, bytes)?)
            }
            Composer::ReadComposerAttachment { attachment_id } => {
                Response::ReadComposerAttachment(self.composer.read_attachment(&attachment_id)?)
            }
        })
    }
}
