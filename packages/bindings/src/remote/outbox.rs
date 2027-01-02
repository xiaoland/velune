use super::*;

#[uniffi::export]
impl VeluneRemoteEndpoint {
    pub fn enqueue_operation(
        &self,
        peer_id: String,
        title: String,
        command: velune_application_api::Command,
    ) -> Result<String, BindingError> {
        let _context = self.owner.runtime.enter();
        Ok(self
            .owner
            .service
            .enqueue_operation(&peer_id, title, command)?)
    }

    pub fn remove_outbox_item(&self, id: String) -> Result<(), BindingError> {
        Ok(self.owner.service.remove_outbox_item(&id)?)
    }

    pub fn outbox_text(&self, id: String) -> Result<String, BindingError> {
        Ok(self.owner.service.outbox_text(&id)?)
    }
}
