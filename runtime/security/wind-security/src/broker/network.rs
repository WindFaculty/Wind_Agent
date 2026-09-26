//! Network Broker (Plan_v1 §PHASE 03.5).
//!
//! Provider traffic (Router -> Network Broker -> provider domain) is allowed
//! only for a whitelisted provider domain. Browser traffic is browser-owned.
//! Generic outbound traffic from an untyped process is denied by default;
//! application-level policy cannot prove a native process never opens a socket,
//! so only typed executables are allowed to run at all.

use serde::{Deserialize, Serialize};

use crate::broker::capability::{Capability, RiskLevel};
use crate::broker::decision::CapabilityDecision;
use crate::broker::process::NetworkClass;

/// How to open the provider-domain gate. Every fail-closed network denial
/// must name it.
///
/// A denial that does not say how to proceed reads like a fault somewhere
/// else: `network broker: provider domain 'kiraai.vn' is not allowed by
/// policy` named no file an operator could edit, and two benchmark campaigns
/// were lost to it. The gate is correct — only the message was unusable.
pub const GATE_REMEDIATION: &str = "add it to [network].provider_domains in config/policy.toml, \
or set agent.model_route = \"in_process\" in config/providers.toml to route the model in-process";

/// Provider domains the router may reach.
///
/// The allowlist is configuration, not a constant: `config/policy.toml` carries
/// it in `[network] provider_domains` and
/// [`crate::policy::config::PolicyConfig::network`] is the loaded form, so an
/// operator-chosen endpoint is trusted by construction instead of by a code
/// change. [`NetworkPolicy::default_providers`] is the default for a policy
/// file that declares no `[network]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkPolicy {
    #[serde(default)]
    pub provider_domains: Vec<String>,
}

impl NetworkPolicy {
    pub fn default_providers() -> Self {
        Self {
            provider_domains: vec![
                "openai.com".to_string(),
                "anthropic.com".to_string(),
                "openrouter.ai".to_string(),
                "deepseek.com".to_string(),
                "googleapis.com".to_string(),
                "azure.com".to_string(),
                "meshy.ai".to_string(),
                "meshy.com".to_string(),
                // Pinned Terminal-Bench 2.1 provider (KiraAI, OpenRouter-
                // compatible). Without it every benchmark trial fails at
                // dispatch at the network allowlist.
                "kiraai.vn".to_string(),
            ],
        }
    }

    /// The one sentence every domain denial is built from, so the actionable
    /// half of the message can never drift between call sites.
    fn domain_denied(&self, host: &str) -> String {
        format!(
            "network broker: provider domain '{host}' is not allowed by policy; {GATE_REMEDIATION}"
        )
    }

    /// Exact or sub-domain match, so `api.openai.com` matches `openai.com` but
    /// `evilopenai.com` does not.
    pub fn allows_domain(&self, domain: &str) -> bool {
        let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        if domain.is_empty() {
            return false;
        }
        if is_loopback_host(&domain) {
            return true;
        }
        self.provider_domains.iter().any(|allowed| {
            let allowed = allowed.to_ascii_lowercase();
            domain == allowed || domain.ends_with(&format!(".{allowed}"))
        })
    }

    /// Validate that an endpoint uses HTTPS, or HTTP only for a loopback
    /// sidecar, then verify that the host is permitted by the policy.
    pub fn validate_endpoint(&self, endpoint: &str) -> Result<String, String> {
        let (scheme, host) = parse_url_scheme_and_host(endpoint)
            .map_err(|err| format!("invalid endpoint URL '{endpoint}': {err}"))?;
        if scheme != "https" && !(scheme == "http" && is_loopback_host(&host)) {
            return Err(format!(
                "network broker: endpoint must use HTTPS to protect credentials, found \
                 '{scheme}'; use an https:// endpoint, or http:// only for a loopback sidecar \
                 (127.0.0.1, ::1)"
            ));
        }
        if !self.allows_domain(&host) {
            return Err(self.domain_denied(&host));
        }
        Ok(host)
    }

    /// Why `resource` is refused, or `None` when it is allowed. `resource` is a
    /// provider host or a full endpoint URL, so a caller can hand a diagnostic
    /// (`wind doctor --why-denied`) whatever the operator typed.
    pub fn explain_denial(&self, resource: &str) -> Option<String> {
        let resource = resource.trim();
        let endpoint = if resource.contains("://") {
            resource.to_string()
        } else {
            format!("https://{resource}")
        };
        self.validate_endpoint(&endpoint).err()
    }
}

fn is_loopback_host(host: &str) -> bool {
    if host == "localhost" || host == "::1" {
        return true;
    }
    let mut parts = host.split('.');
    parts.next() == Some("127") && parts.all(|part| part.parse::<u8>().is_ok())
}

/// Parse a URL into its (scheme, host) tuple without external dependencies,
/// securely stripping credentials/userinfo and ports, and rejecting empty or malformed inputs.
pub fn parse_url_scheme_and_host(input: &str) -> Result<(String, String), &'static str> {
    let input = input.trim();
    if input.is_empty() {
        return Err("URL is empty");
    }
    let (scheme, rest) = input.split_once("://").ok_or("missing URL scheme")?;
    let scheme = scheme.to_ascii_lowercase();
    // Strip query string and fragment
    let path_and_authority = rest.split(['?', '#']).next().unwrap_or(rest);
    // Extract authority (part before first '/')
    let authority = path_and_authority
        .split('/')
        .next()
        .unwrap_or(path_and_authority);
    // Strip userinfo (user:pass@host) from right side
    let host_and_port = authority.rsplit('@').next().unwrap_or(authority);
    // Handle IPv6 literal [::1]:port vs host:port
    let host = if host_and_port.starts_with('[') {
        let closing = host_and_port.find(']').ok_or("malformed IPv6 literal")?;
        &host_and_port[1..closing]
    } else {
        host_and_port.split(':').next().unwrap_or(host_and_port)
    };
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() {
        return Err("URL host is empty");
    }
    Ok((scheme, host))
}

/// Network authority for one runtime.
#[derive(Clone)]
pub struct NetworkBroker {
    policy: NetworkPolicy,
}

impl NetworkBroker {
    pub fn new(policy: NetworkPolicy) -> Self {
        Self { policy }
    }

    pub fn policy(&self) -> &NetworkPolicy {
        &self.policy
    }

    /// Decide an LLM provider request. The router calls this before opening a
    /// connection to the provider domain.
    pub fn evaluate_provider(&self, domain: &str) -> CapabilityDecision {
        let resource = domain.trim().to_ascii_lowercase();
        if self.policy.allows_domain(&resource) {
            CapabilityDecision::allow(
                Capability::NetworkProviderRequest,
                resource,
                "allow.network.provider",
                "whitelisted LLM provider domain",
                RiskLevel::Low,
            )
        } else {
            CapabilityDecision::deny(
                Capability::NetworkProviderRequest,
                resource,
                "deny.network.domain",
                format!("domain is not a whitelisted LLM provider; {GATE_REMEDIATION}"),
                RiskLevel::High,
            )
        }
    }

    /// Generic outbound traffic from an untyped process is always denied.
    pub fn evaluate_generic_process(&self, resource: &str) -> CapabilityDecision {
        CapabilityDecision::deny(
            Capability::NetworkProviderRequest,
            resource.to_string(),
            "deny.network.generic_process",
            "generic process network access is denied by default",
            RiskLevel::High,
        )
    }

    /// Decide network authority for a typed process from its declared
    /// [`NetworkClass`]. A process that is not permitted to reach a provider is
    /// denied by default (`DENY_DEFAULT`); only `ProviderOnly` processes may
    /// connect, and only to the whitelisted provider domains.
    pub fn evaluate_process_network(
        &self,
        tool_id: &str,
        network: NetworkClass,
    ) -> CapabilityDecision {
        let resource = tool_id.to_string();
        match network {
            NetworkClass::Denied => CapabilityDecision::deny(
                Capability::NetworkProviderRequest,
                resource,
                "deny.network.process",
                "process network access is denied by default",
                RiskLevel::High,
            ),
            NetworkClass::ProviderOnly => CapabilityDecision::allow(
                Capability::NetworkProviderRequest,
                resource,
                "allow.network.process.provider_only",
                "process may reach whitelisted provider domains only",
                RiskLevel::Low,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_whitelist_matches_subdomains_only() {
        let policy = NetworkPolicy::default_providers();
        assert!(policy.allows_domain("api.openai.com"));
        assert!(policy.allows_domain("openai.com"));
        assert!(!policy.allows_domain("evilopenai.com"));
        assert!(!policy.allows_domain("example.com"));
    }

    #[test]
    fn loopback_http_is_allowed_only_for_loopback_hosts() {
        let policy = NetworkPolicy::default_providers();
        assert!(policy.validate_endpoint("http://127.0.0.1:8080").is_ok());
        assert!(policy.validate_endpoint("http://[::1]:8080").is_ok());
        assert!(policy
            .validate_endpoint("http://127.0.0.1.evil.test")
            .is_err());
        assert!(policy.validate_endpoint("http://openrouter.ai").is_err());
    }

    /// B1: a fail-closed denial must name the way to open the gate. Asserting
    /// only that an error exists is what let two benchmark campaigns die on a
    /// message that read like a harness fault.
    #[test]
    fn denied_domain_names_how_to_open_the_gate() {
        let policy = NetworkPolicy::default_providers();
        let error = policy
            .validate_endpoint("https://kiraai.example/v1")
            .expect_err("an unlisted domain must stay denied");
        assert!(
            error.contains("provider domain 'kiraai.example' is not allowed by policy"),
            "the message must name what was refused: {error}"
        );
        for gate in [
            "[network].provider_domains",
            "config/policy.toml",
            "agent.model_route = \"in_process\"",
        ] {
            assert!(
                error.contains(gate),
                "the message must name {gate}: {error}"
            );
        }
        // The broker decision path carries the same remediation, so an audit
        // reader is not left with a bare "not a whitelisted LLM provider".
        let decision = NetworkBroker::new(policy).evaluate_provider("kiraai.example");
        assert!(!decision.is_allow());
        assert!(
            decision.reason.contains("[network].provider_domains"),
            "the decision reason must name the gate: {}",
            decision.reason
        );
    }

    /// B1: the scheme gate is fail-closed too, so it names the two shapes that
    /// are accepted instead of only the one that is rejected.
    #[test]
    fn non_https_endpoint_names_the_accepted_shapes() {
        let policy = NetworkPolicy::default_providers();
        let error = policy
            .validate_endpoint("ftp://openai.com/v1")
            .expect_err("a non-HTTPS endpoint must stay denied");
        assert!(
            error.contains("https://") && error.contains("loopback sidecar"),
            "the message must name both accepted shapes: {error}"
        );
    }

    /// B1/B2: `explain_denial` is the operator-facing entry point, so a bare
    /// host and a full URL must reach the same verdict and a loopback endpoint
    /// must not be reported as denied.
    #[test]
    fn explain_denial_accepts_a_host_or_a_url() {
        let policy = NetworkPolicy::default_providers();
        assert!(policy.explain_denial("api.openai.com").is_none());
        assert!(policy.explain_denial("https://api.openai.com/v1").is_none());
        assert!(policy.explain_denial("http://127.0.0.1:8080").is_none());
        let denied = policy
            .explain_denial("KiraAI.example.")
            .expect("an unlisted host must be explained");
        assert!(denied.contains("[network].provider_domains"), "{denied}");
    }
}
