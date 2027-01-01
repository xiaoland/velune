use super::*;
use velune_remote::{PortForward, PortForwardDirection};

#[uniffi::export]
impl VeluneRemoteEndpoint {
    pub fn set_port_forward_ingress(&self, enabled: bool) -> Result<(), BindingError> {
        Ok(self.owner.service.set_port_forward_ingress(enabled)?)
    }

    pub fn start_port_forward(
        &self,
        peer_id: String,
        direction: PortForwardDirection,
        target: String,
        listen_port: String,
    ) -> Result<PortForward, BindingError> {
        Ok(self
            .owner
            .runtime
            .block_on(self.owner.service.start_port_forward(
                &peer_id,
                direction,
                &target,
                &listen_port,
            ))?)
    }

    pub fn stop_port_forward(&self, id: String) -> Result<(), BindingError> {
        Ok(self
            .owner
            .runtime
            .block_on(self.owner.service.stop_port_forward(&id))?)
    }
}
