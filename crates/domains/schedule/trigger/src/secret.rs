//! Webhook secrets, kept in the credential store of the system.

use windagent_redaction::register_secret;
use windagent_types::{Failure, TriggerId};

use crate::core::Core;
use crate::error::{internal, invalid};
use crate::template;

fn validate(secret: &str) -> Result<(), Failure> {
    if !(16..=256).contains(&secret.len()) || !secret.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(invalid(
            "webhook_secret phải dài 16..=256 ký tự ASCII in được",
        ));
    }
    Ok(())
}

impl Core {
    fn secret_target(&self, trigger_id: &TriggerId) -> Result<String, Failure> {
        if !template::valid_trigger_id(trigger_id.as_str()) {
            return Err(invalid("invalid trigger id"));
        }
        let provider = format!("orch.webhook.{}", trigger_id.as_str());
        if provider.len() > 64 {
            return Err(invalid("trigger id too long for credential target"));
        }
        Ok(windagent_platform::cred::target(self.profile, &provider))
    }

    pub(crate) fn write_secret(&self, trigger_id: &TriggerId, secret: &str) -> Result<(), Failure> {
        validate(secret)?;
        let target = self.secret_target(trigger_id)?;
        register_secret(secret);
        self.host
            .write_secret(&target, secret)
            .map_err(|error| internal(format!("cannot store webhook secret: {error}")))
    }

    pub(crate) fn read_secret(&self, trigger_id: &TriggerId) -> Result<Option<String>, Failure> {
        let target = self.secret_target(trigger_id)?;
        let secret = self
            .host
            .read_secret(&target)
            .map_err(|error| internal(format!("cannot read webhook secret: {error}")))?;
        if let Some(secret) = &secret {
            register_secret(secret);
        }
        Ok(secret)
    }

    pub(crate) fn has_secret(&self, trigger_id: &TriggerId) -> bool {
        matches!(self.read_secret(trigger_id), Ok(Some(_)))
    }

    pub(crate) fn delete_secret(&self, trigger_id: &TriggerId) {
        if let Ok(target) = self.secret_target(trigger_id) {
            let _ = self.host.delete_secret(&target);
        }
    }
}
