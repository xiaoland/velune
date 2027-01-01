use crate::{EndpointDescriptor, RemoteError, Result, protocol::Reply};

pub(crate) fn accept(peer: &str, reply: Reply) -> Result<EndpointDescriptor> {
    let Reply::Hello(descriptor) = reply else {
        return Err(RemoteError::Protocol);
    };
    descriptor.validate(peer)?;
    Ok(descriptor)
}
