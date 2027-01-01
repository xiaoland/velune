use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn authentication_inspect(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<AuthenticationMetadata, BindingError> {
        request!(
            self,
            "authentication_inspect",
            InspectAuthentication {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn authentication_start(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<AuthenticationProgress, BindingError> {
        request!(
            self,
            "authentication_start",
            StartAuthentication {
                gateway_id,
                provider_id
            }
        )
    }

    pub fn authentication_logout(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "authentication_logout",
            LogoutAuthentication {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn authentication_poll(&self) -> Result<AuthenticationProgress, BindingError> {
        request!(self, "authentication_poll", PollAuthentication)
    }

    pub fn authentication_reply(
        &self,
        prompt_id: String,
        value: String,
    ) -> Result<AuthenticationProgress, BindingError> {
        request!(
            self,
            "authentication_reply",
            ReplyAuthentication { prompt_id, value }
        )
    }

    pub fn authentication_cancel(&self) -> Result<AuthenticationProgress, BindingError> {
        request!(self, "authentication_cancel", CancelAuthentication)
    }

    pub fn inspect_runtime_authentication(
        &self,
        runtime_id: String,
    ) -> Result<RuntimeAuthenticationStatus, BindingError> {
        request!(
            self,
            "inspect_runtime_authentication",
            InspectRuntimeAuthentication { runtime_id }
        )
    }

    pub fn start_runtime_authentication(
        &self,
        runtime_id: String,
    ) -> Result<RuntimeAuthenticationProgress, BindingError> {
        request!(
            self,
            "start_runtime_authentication",
            StartRuntimeAuthentication { runtime_id }
        )
    }

    pub fn poll_runtime_authentication(
        &self,
        runtime_id: String,
    ) -> Result<RuntimeAuthenticationProgress, BindingError> {
        request!(
            self,
            "poll_runtime_authentication",
            PollRuntimeAuthentication { runtime_id }
        )
    }

    pub fn cancel_runtime_authentication(&self, runtime_id: String) -> Result<(), BindingError> {
        request!(
            self,
            "cancel_runtime_authentication",
            CancelRuntimeAuthentication { runtime_id };
            unit
        )
    }

    pub fn logout_runtime_authentication(
        &self,
        runtime_id: String,
    ) -> Result<RuntimeAuthenticationStatus, BindingError> {
        request!(
            self,
            "logout_runtime_authentication",
            LogoutRuntimeAuthentication { runtime_id }
        )
    }
}
