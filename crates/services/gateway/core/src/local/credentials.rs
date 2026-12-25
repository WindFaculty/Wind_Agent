//! The credential store and prompt run on the Gateway side.

use windagent_platform::cred;
use windagent_redaction::register_secret;
use zeroize::Zeroizing;

use super::*;

impl GatewayCore {
    fn target(&self, id: &ProviderId) -> String {
        cred::target(self.profile, id.as_str())
    }

    fn validate_credential_provider(&self, id: &ProviderId) -> Result<String, Failure> {
        if let Some(provider) = self
            .gateway
            .providers()
            .into_iter()
            .find(|item| &item.id == id)
        {
            if provider.auth == AuthKind::None {
                return Err(ErrorCode::InvalidParams.into());
            }
            return Ok(provider.name);
        }
        if KEY_ONLY_CREDENTIALS.contains(&id.as_str()) {
            return Ok(id.as_str().to_owned());
        }
        Err(ErrorCode::NotFound.into())
    }

    pub(super) async fn prompt(
        &self,
        id: &ProviderId,
        hwnd: u64,
    ) -> Result<CredentialPromptResult, Failure> {
        let name = self.validate_credential_provider(id)?;
        if id.as_str() == CODEX_PROVIDER_ID {
            let host = Arc::clone(&self.host);
            let headless = self.memory.is_some();
            let result = self
                .gateway
                .codex_login_with(&move |url| {
                    let host = Arc::clone(&host);
                    Box::pin(async move {
                        if headless {
                            Ok(())
                        } else {
                            host.open_codex_login(url).await
                        }
                    })
                })
                .await;
            let stored = result.is_ok() || result == Err("codex_catalog");
            return Ok(CredentialPromptResult {
                outcome: PromptOutcome {
                    stored,
                    error_code: result.err().map(str::to_owned),
                },
                state: if stored {
                    CredentialPromptState::Stored
                } else {
                    CredentialPromptState::Rejected
                },
            });
        }

        let target = self.target(id);
        let raw = if let Some(memory) = &self.memory {
            memory.read(id).map_err(|_| ErrorCode::Internal)?
        } else {
            let prompt_target = target.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                cred::prompt(&prompt_target, &name, hwnd as isize)
            })
            .await
            .map_err(|_| ErrorCode::Internal)?
            .map_err(|_| ErrorCode::Internal)?;
            if outcome == cred::PromptOutcome::Stored {
                cred::read(&target).map_err(|_| ErrorCode::Internal)?
            } else {
                None
            }
        };

        let Some(raw) = raw else {
            return Ok(CredentialPromptResult {
                outcome: PromptOutcome {
                    stored: false,
                    error_code: None,
                },
                state: CredentialPromptState::Cancelled,
            });
        };
        let result = match normalise_key(id.as_str(), raw.as_str()) {
            Ok(trimmed) => {
                if trimmed != raw.as_str() {
                    self.write_key(id, &trimmed)?;
                }
                register_secret(&trimmed);
                CredentialPromptResult {
                    outcome: PromptOutcome {
                        stored: true,
                        error_code: None,
                    },
                    state: CredentialPromptState::Stored,
                }
            }
            Err(error) => {
                self.remove_key(id).await.map_err(|_| ErrorCode::Internal)?;
                CredentialPromptResult {
                    outcome: PromptOutcome {
                        stored: false,
                        error_code: Some(error.code().into()),
                    },
                    state: CredentialPromptState::Rejected,
                }
            }
        };
        self.gateway.clear_provider_quarantine(id);
        Ok(result)
    }

    pub(super) fn store_key(
        &self,
        id: &ProviderId,
        value: CredentialValue,
        test: bool,
    ) -> Result<(), Failure> {
        let value = Zeroizing::new(value.0);
        if test {
            let Some(memory) = &self.memory else {
                return Err(ErrorCode::NotFound.into());
            };
            memory.insert(id, &value);
            register_secret(&value);
            return Ok(());
        }
        self.validate_credential_provider(id)?;
        if id.as_str() == CODEX_PROVIDER_ID {
            return Err(ErrorCode::InvalidParams.into());
        }
        let key = Zeroizing::new(
            normalise_key(id.as_str(), &value).map_err(|_| ErrorCode::InvalidParams)?,
        );
        self.write_key(id, &key)?;
        register_secret(&key);
        self.gateway.clear_provider_quarantine(id);
        Ok(())
    }

    fn write_key(&self, id: &ProviderId, value: &str) -> Result<(), Failure> {
        if let Some(memory) = &self.memory {
            memory.insert(id, value);
        } else {
            cred::write(&self.target(id), value).map_err(|_| ErrorCode::Internal)?;
        }
        Ok(())
    }

    pub(super) async fn remove_key(&self, id: &ProviderId) -> Result<(), String> {
        if let Some(memory) = &self.memory {
            memory.remove(id);
        } else {
            let target = self.target(id);
            tokio::task::spawn_blocking(move || cred::delete(&target))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}
