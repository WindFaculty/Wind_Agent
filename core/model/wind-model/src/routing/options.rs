//! Provider-option protocol agreement (moved from the gateway at P05).
//!
//! Provider options carry a protocol discriminator and may only be passed to
//! an instance speaking the same protocol. This gate applies to the primary
//! and to every fallback candidate (never forward another protocol's options).

use crate::application::config::ProviderInstanceConfig;
use crate::catalog::ProviderProtocol;
use crate::domain::{ProviderError, ProviderErrorKind, ProviderOptions};

pub fn provider_options_protocol(
    options: Option<&ProviderOptions>,
    instance: &ProviderInstanceConfig,
) -> Result<(), ProviderError> {
    let Some(options) = options else {
        return Ok(());
    };
    match ProviderProtocol::from_str(&options.protocol) {
        Some(protocol) if protocol == instance.protocol => Ok(()),
        _ => Err(ProviderError::new(
            ProviderErrorKind::InvalidRequest,
            format!(
                "provider options protocol {:?} does not match instance {} protocol {:?}",
                options.protocol,
                instance.instance_id,
                instance.protocol.as_str()
            ),
        )),
    }
}
