use super::*;

impl Stored {
    pub(super) fn forget(&mut self, context: &ComposerContextKey) -> Result<(), Error> {
        if context == &ComposerContextKey::NewConversation {
            return Err(Error::invalid(
                "cannot remove the global new-conversation input",
            ));
        }
        validate_context(context)?;
        self.remove_followed_draft(context);
        self.state
            .bindings
            .retain(|binding| &binding.context != context);
        self.state
            .targets
            .retain(|target| &target.context != context);
        self.unseeded_targets.remove(context);
        Ok(())
    }
}

impl ComposerInputs {
    /// The caller orders this write with every other edit to the composer catalog.
    pub(crate) fn deleted_context(&self, conversation_id: String) -> ComposerContextKey {
        ComposerContextKey::Conversation {
            owner_id: self.owner_id(),
            conversation_id,
        }
    }

    pub(crate) fn prepare_forget(
        &self,
        context: ComposerContextKey,
        deleted: bool,
    ) -> impl FnOnce() -> Result<Arc<Stored>, Error> + use<> {
        let path = self.path.clone();
        let previous = self.stored.clone();
        let attachments = self.attachments.clone();
        move || {
            let mut next = previous.as_ref().clone();
            let revision = next
                .state
                .revision
                .checked_add(1)
                .ok_or_else(|| Error::invalid("共享输入修订已达上限"))?;
            if deleted {
                next.orphan_drafts(&context);
                next.forget_submissions(&context)?;
            }
            next.forget(&context)?;
            if next.state == previous.state && next.drafts == previous.drafts {
                return Ok(previous);
            }
            next.state.revision = revision;
            next.reconcile_drafts(&previous);
            let removed = next.prune_submission_attachments(&previous);
            commit(&path, &serde_json::to_vec_pretty(&next)?)?;
            for id in removed {
                let _ = fs::remove_dir_all(attachments.join(id));
            }
            Ok(Arc::new(next))
        }
    }

    pub(crate) fn install_cleanup(&mut self, next: Arc<Stored>) {
        self.stored = next;
    }
}

impl Stored {
    pub(crate) fn cleanup_update(&self) -> ComposerInputUpdate {
        ComposerInputUpdate {
            revision: self.state.revision,
            state: Some(self.snapshot()),
            atomic_creation: true,
            submission: None,
        }
    }
}
