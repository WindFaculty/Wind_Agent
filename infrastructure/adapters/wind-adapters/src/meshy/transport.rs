//! Meshy adapter: the live reqwest transport behind the integration ports.
//!
//! HTTP mechanics (reqwest, tokio runtime, TLS, timeouts) live here in the
//! adapter layer; the domain in `wind-integration-meshy` never sees them. The
//! API key is borrowed per call and never stored in a log or artifact.

use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Builder;
use wind_integration_meshy::{
    client,
    transport::{AssetFetcher, FetchError, MeshyTransport, SubmitReceipt, TaskStatus},
    MeshyApiKey, MeshyError, MeshyRequest,
};

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const USER_AGENT: &str = "windagent-wp09/0.1";

/// Live Meshy v2 transport.
pub struct ReqwestMeshyTransport {
    endpoint: String,
    api_key: MeshyApiKey,
    connect_timeout: Duration,
    request_timeout: Duration,
    broker: Option<Arc<wind_security::CapabilityBroker>>,
}

impl ReqwestMeshyTransport {
    pub fn new(endpoint: Option<String>, api_key: MeshyApiKey) -> Self {
        Self {
            endpoint: endpoint
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| client::DEFAULT_MESHY_ENDPOINT.to_string()),
            api_key,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            broker: None,
        }
    }

    pub fn with_broker(mut self, broker: Arc<wind_security::CapabilityBroker>) -> Self {
        self.broker = Some(broker);
        self
    }

    /// Load the endpoint/key from the environment, if a key is configured.
    pub fn from_env() -> Option<Self> {
        MeshyApiKey::from_env().map(|key| Self::new(None, key))
    }

    fn client(&self) -> Result<reqwest::Client, MeshyError> {
        reqwest::Client::builder()
            .connect_timeout(self.connect_timeout)
            .timeout(self.request_timeout)
            .build()
            .map_err(|error| MeshyError::Transport {
                message: format!("cannot build meshy HTTP client: {error}"),
            })
    }

    fn authorize(
        &self,
        url: &str,
        effect: &str,
    ) -> Result<
        (
            wind_security::CapabilityRequest,
            wind_security::CapabilityDecision,
        ),
        MeshyError,
    > {
        let broker = self.broker.as_ref().ok_or_else(|| MeshyError::Transport {
            message: "meshy network broker is not configured".to_string(),
        })?;
        let host = broker
            .network()
            .policy()
            .validate_endpoint(url)
            .map_err(|message| MeshyError::Transport { message })?;
        let request = wind_security::CapabilityRequest::new(
            "meshy",
            wind_security::Capability::NetworkProviderRequest,
            host,
            serde_json::json!({"url": url, "effect": effect}),
        );
        let decision = broker.evaluate(&request);
        if !decision.is_allow() {
            let _ = broker.record_external(&request, effect, "DENIED", &decision);
            return Err(MeshyError::Transport {
                message: decision.reason,
            });
        }
        broker
            .record_external(&request, effect, "AUTHORIZED", &decision)
            .map_err(|error| MeshyError::Transport {
                message: format!("meshy audit authorization failed: {error}"),
            })?;
        Ok((request, decision))
    }

    fn send(
        &self,
        method: reqwest::Method,
        url: String,
        body: Option<serde_json::Value>,
        timeout_is_unknown: bool,
    ) -> Result<Vec<u8>, MeshyError> {
        let (capability_request, decision) = self.authorize(&url, "network.meshy.request")?;
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| MeshyError::Transport {
                message: format!("cannot start meshy transport runtime: {error}"),
            })?;
        let client = self.client()?;
        let authorization = format!("Bearer {}", self.api_key.expose());

        let result = runtime.block_on(async move {
            let mut request = client
                .request(method, url)
                .header("Authorization", authorization)
                .header("Content-Type", "application/json")
                .header("User-Agent", USER_AGENT);
            if let Some(body) = body {
                request = request.json(&body);
            }
            let response = request
                .send()
                .await
                .map_err(|error| map_send_error(&error, timeout_is_unknown))?;
            let status = response.status();
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok());
            let bytes = response
                .bytes()
                .await
                .map_err(|error| map_send_error(&error, timeout_is_unknown))?;
            if status.is_success() {
                Ok(bytes.to_vec())
            } else {
                Err(client::parse_http_error(
                    status.as_u16(),
                    &bytes,
                    retry_after,
                ))
            }
        });
        let audit_result = if result.is_ok() {
            "SUCCEEDED"
        } else {
            "FAILED"
        };
        self.broker
            .as_ref()
            .expect("broker checked before transport")
            .record_external(
                &capability_request,
                "network.meshy.request",
                audit_result,
                &decision,
            )
            .map_err(|error| MeshyError::Transport {
                message: format!("meshy audit completion failed: {error}"),
            })?;
        result
    }
}

impl MeshyTransport for ReqwestMeshyTransport {
    fn submit(&self, request: &MeshyRequest) -> Result<SubmitReceipt, MeshyError> {
        if self.api_key.is_empty() {
            return Err(MeshyError::Unauthorized);
        }
        let url = format!(
            "{}{}",
            self.endpoint.trim_end_matches('/'),
            client::submit_path()
        );
        // A submit timeout has an unknown outcome: a paid task may exist.
        let bytes = self.send(
            reqwest::Method::POST,
            url,
            Some(client::submit_body(request)),
            true,
        )?;
        Ok(SubmitReceipt {
            task_id: client::parse_submit_response(&bytes)?,
        })
    }

    fn poll(&self, task_id: &str) -> Result<TaskStatus, MeshyError> {
        if self.api_key.is_empty() {
            return Err(MeshyError::Unauthorized);
        }
        let url = format!(
            "{}{}",
            self.endpoint.trim_end_matches('/'),
            client::status_path(task_id)
        );
        let bytes = self.send(reqwest::Method::GET, url, None, false)?;
        let mut status = client::parse_task_status(&bytes)?;
        if status.task_id.is_empty() {
            status.task_id = task_id.to_string();
        }
        Ok(status)
    }
}

/// Live asset fetcher for signed CDN URLs.
pub struct ReqwestAssetFetcher {
    client: reqwest::Client,
    broker: Option<Arc<wind_security::CapabilityBroker>>,
}

impl ReqwestAssetFetcher {
    pub fn new() -> Result<Self, MeshyError> {
        let client = reqwest::Client::builder()
            .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
            .timeout(DEFAULT_REQUEST_TIMEOUT)
            .build()
            .map_err(|error| MeshyError::Transport {
                message: format!("cannot build asset HTTP client: {error}"),
            })?;
        Ok(Self {
            client,
            broker: None,
        })
    }

    pub fn with_broker(mut self, broker: Arc<wind_security::CapabilityBroker>) -> Self {
        self.broker = Some(broker);
        self
    }
}

fn authorize_asset_url(
    broker: Option<&Arc<wind_security::CapabilityBroker>>,
    url: &str,
) -> Result<
    (
        wind_security::CapabilityRequest,
        wind_security::CapabilityDecision,
    ),
    FetchError,
> {
    let broker = broker.ok_or_else(|| FetchError::Transport {
        message: "meshy asset network broker is not configured".to_string(),
    })?;
    let host = broker
        .network()
        .policy()
        .validate_endpoint(url)
        .map_err(|message| FetchError::Transport { message })?;
    let request = wind_security::CapabilityRequest::new(
        "meshy",
        wind_security::Capability::NetworkProviderRequest,
        host,
        serde_json::json!({"url": url, "effect": "network.meshy.asset"}),
    );
    let decision = broker.evaluate(&request);
    if !decision.is_allow() {
        let _ = broker.record_external(&request, "network.meshy.asset", "DENIED", &decision);
        return Err(FetchError::Transport {
            message: decision.reason,
        });
    }
    broker
        .record_external(&request, "network.meshy.asset", "AUTHORIZED", &decision)
        .map_err(|error| FetchError::Transport {
            message: format!("meshy asset audit authorization failed: {error}"),
        })?;
    Ok((request, decision))
}

impl AssetFetcher for ReqwestAssetFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        let (capability_request, decision) = authorize_asset_url(self.broker.as_ref(), url)?;
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| FetchError::Transport {
                message: format!("cannot start asset transport runtime: {error}"),
            })?;
        let client = self.client.clone();
        let url = url.to_string();
        let result = runtime.block_on(async move {
            let response = client
                .get(&url)
                .header("User-Agent", USER_AGENT)
                .send()
                .await
                .map_err(|error| FetchError::Transport {
                    message: error.to_string(),
                })?;
            let status = response.status();
            if status.is_success() {
                return response
                    .bytes()
                    .await
                    .map(|bytes| bytes.to_vec())
                    .map_err(|error| FetchError::Transport {
                        message: error.to_string(),
                    });
            }
            match status.as_u16() {
                403 | 410 => Err(FetchError::Expired {
                    status: status.as_u16(),
                }),
                404 => Err(FetchError::NotFound),
                other => Err(FetchError::Transport {
                    message: format!("asset download failed with HTTP {other}"),
                }),
            }
        });
        let audit_result = if result.is_ok() {
            "SUCCEEDED"
        } else {
            "FAILED"
        };
        self.broker
            .as_ref()
            .expect("broker checked before transport")
            .record_external(
                &capability_request,
                "network.meshy.asset",
                audit_result,
                &decision,
            )
            .map_err(|error| FetchError::Transport {
                message: format!("meshy asset audit completion failed: {error}"),
            })?;
        result
    }
}

/// Map a reqwest send error. A submit timeout is an unknown outcome (a paid
/// task may exist), not a plain transport failure.
fn map_send_error(error: &reqwest::Error, timeout_is_unknown: bool) -> MeshyError {
    if timeout_is_unknown && error.is_timeout() {
        MeshyError::SubmitOutcomeUnknown
    } else {
        MeshyError::Transport {
            message: error.to_string(),
        }
    }
}
