use crate::*;
use velune_remote::DeviceLocator;

#[derive(Clone, uniffi::Record)]
pub struct BindingPairingOfferInfo {
    pub issuer: String,
    pub name: String,
    pub expires_at_unix_seconds: u64,
    pub locator: DeviceLocator,
}

#[uniffi::export]
pub fn decode_remote_offer(encoded: String) -> Result<BindingPairingOfferInfo, BindingError> {
    let offer = velune_remote::PairingOffer::decode(&encoded)?;
    Ok(BindingPairingOfferInfo {
        issuer: offer.issuer,
        name: offer.name,
        expires_at_unix_seconds: offer.expires_at_unix_seconds,
        locator: offer.locator,
    })
}
