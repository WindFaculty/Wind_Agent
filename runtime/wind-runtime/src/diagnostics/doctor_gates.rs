//! The doctor checks that report a *gate*: the provider allowlist, the
//! `model_route` default, the gateway request-deadline clamp and the
//! `--why-denied` answer.
//!
//! They live apart from `run_doctor` because they are the checks that only
//! fail closed later, at dispatch time, and the whole point of running the
//! doctor is to see them up front. Each one is a pure function of resolved
//! configuration — nothing here mutates configuration, storage or the network —
//! and each one reuses the gate's own refusal text
//! ([`NetworkPolicy::explain_denial`]) instead of paraphrasing it, so an
//! operator grepping a campaign log finds the same sentence in both places.

use std::collections::BTreeMap;
use std::path::Path;
use wind_platform::configuration::provider::MODEL_ROUTE_IN_PROCESS;
use wind_platform::configuration::{ProviderConfig, ProviderInstanceSettings};
use wind_security::NetworkPolicy;

use super::doctor::{Check, CheckStatus};

/// Environment variables that bind this process to a standalone router.
const ROUTER_ENV_VARS: [&str; 2] = ["WIND_ROUTER_URL", "WIND_ROUTER_ADDR"];

/// The provider allowlist the broker enforces, resolved the way the broker
/// resolves it: `config/policy.toml` (then the global config directory) via
/// [`crate::composition::tooling::ToolingConfig`]. A policy file that declares
/// no `[network]` yields [`NetworkPolicy::default_providers`], so the doctor
/// reports the same list the runtime uses instead of a re-derived guess.
pub(crate) fn effective_network_policy(workspace_root: &Path) -> Result<NetworkPolicy, String> {
    crate::composition::tooling::ToolingConfig::load(workspace_root)
        .map(|tooling| tooling.policy.network)
        .map_err(|error| error.to_string())
}

/// B1/B2: report the enforced allowlist and every configured provider endpoint
/// it refuses. The refusal text already carries its own remediation
/// ([`NetworkPolicy::explain_denial`]), so this check only surfaces it.
pub(crate) fn check_network(
    policy: &NetworkPolicy,
    instances: &[ProviderInstanceSettings],
) -> Check {
    let source = if *policy == NetworkPolicy::default_providers() {
        "built-in default (no [network] in policy.toml)"
    } else {
        "config/policy.toml [network] provider_domains"
    };
    let mut denied: Vec<String> = instances
        .iter()
        .filter_map(|instance| {
            instance
                .endpoint
                .as_deref()
                .and_then(|endpoint| policy.explain_denial(endpoint))
                .map(|reason| format!("instance {}: {reason}", instance.id))
        })
        .collect();
    if denied.is_empty() {
        return Check {
            status: CheckStatus::Pass,
            detail: format!(
                "{} domain(s) allowed [{source}]: {}",
                policy.provider_domains.len(),
                policy.provider_domains.join(", ")
            ),
        };
    }
    denied.sort();
    denied.dedup();
    Check {
        status: CheckStatus::Fail,
        detail: format!("[{source}] refused: {}", denied.join(" | ")),
    }
}

/// B1: the `model_route` default fails closed for a live provider, and the
/// refusal only surfaces on the first model call — which is how two campaigns
/// learned about it by running out. The doctor names the gate up front.
pub(crate) fn check_model_route(
    providers: &ProviderConfig,
    env: &BTreeMap<String, String>,
) -> Check {
    let live: Vec<&str> = providers
        .instances
        .iter()
        .filter(|instance| !instance.protocol.eq_ignore_ascii_case("scripted"))
        .map(|instance| instance.id.as_str())
        .collect();
    if live.is_empty() {
        return Check {
            status: CheckStatus::Skip,
            detail: "no live provider instance; the model-route gate does not apply".to_string(),
        };
    }
    let route = providers.agent.model_route.as_str();
    if route == MODEL_ROUTE_IN_PROCESS {
        return Check {
            status: CheckStatus::Pass,
            detail: format!(
                "agent.model_route = \"{route}\"; live instance(s) {} resolve in-process",
                live.join(", ")
            ),
        };
    }
    if let Some(variable) = ROUTER_ENV_VARS.iter().find(|name| {
        env.get(**name)
            .is_some_and(|value| !value.trim().is_empty())
    }) {
        return Check {
            status: CheckStatus::Pass,
            detail: format!(
                "agent.model_route = \"{route}\" with {variable} set; live instance(s) {} resolve \
                 through the standalone router",
                live.join(", ")
            ),
        };
    }
    Check {
        status: CheckStatus::Fail,
        // The literal the runtime raises is quoted verbatim: an operator
        // grepping a campaign log for the refusal must find this sentence.
        detail: format!(
            "agent.model_route is \"{route}\" (the default when omitted) and no standalone router \
             is bound to this process ({} unset), so live instance(s) {} fail closed on the first \
             model call with \"live model provider requires the standalone router\"; set \
             agent.model_route = \"{MODEL_ROUTE_IN_PROCESS}\" in config/providers.toml, or start \
             the router and set WIND_ROUTER_URL",
            ROUTER_ENV_VARS.join("/"),
            live.join(", ")
        ),
    }
}

/// B5: the gateway clamps the request deadline to
/// `gateway.max_request_duration_ms` and applies it to the whole dispatch, so
/// the effective deadline is `min(overall_timeout_ms, cap)`. When the cap is at
/// or above the instance deadline, the clamp is a no-op and a per-request
/// duration *is* the whole-stream budget — and measured TTFT reaches 300s on
/// hard tasks, so one request can spend the entire allowance before a first
/// token exists. The per-request cap must therefore stay strictly below the
/// instance deadline.
pub(crate) fn check_provider_timeouts(providers: &ProviderConfig) -> Check {
    let cap = providers.gateway.max_request_duration_ms;
    // The effective deadline is `min(overall_timeout_ms, cap)`, so the
    // instance deadline only takes effect while it is at or below the cap. A cap
    // BELOW the instance deadline therefore silently overrides what the operator
    // configured — the P40 defect, which cut 28 healthy tasks at 120 s while the
    // instances asked for 600 s. Fail closed on exactly that direction.
    let offenders: Vec<String> = providers
        .instances
        .iter()
        .filter_map(|instance| {
            let overall = instance.overall_timeout_ms?;
            (overall > cap)
                .then(|| format!("instance {}: overall_timeout_ms = {overall}", instance.id))
        })
        .collect();
    if offenders.is_empty() {
        return Check {
            status: CheckStatus::Pass,
            detail: format!(
                "every instance overall_timeout_ms is at or below the gateway cap ({cap} ms), so \
                 the configured deadline is what binds"
            ),
        };
    }
    Check {
        status: CheckStatus::Fail,
        detail: format!(
            "gateway.max_request_duration_ms = {cap} ms but {}; the effective deadline is \
             min(overall_timeout_ms, cap), so a cap below the instance deadline silently overrides \
             the configured deadline and every request is cut at {cap} ms. Raise \
             gateway.max_request_duration_ms to at least the largest instance overall_timeout_ms, \
             or lower that deadline to what you actually intend",
            offenders.join("; ")
        ),
    }
}

/// B1/Phase B gate: the one-sentence answer to "why is this provider endpoint
/// is refused", with the gate's own remediation attached.
pub(crate) fn check_why_denied(target: &str, policy: &NetworkPolicy) -> Check {
    match policy.explain_denial(target) {
        Some(reason) => Check {
            status: CheckStatus::Fail,
            detail: reason,
        },
        None => Check {
            status: CheckStatus::Pass,
            detail: format!(
                "'{target}' is allowed by [network].provider_domains ({} domain(s) allowed)",
                policy.provider_domains.len()
            ),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_platform::configuration::{AgentSettings, GatewaySettings};
    use wind_security::PolicyConfig;

    fn instance(
        id: &str,
        protocol: &str,
        endpoint: Option<&str>,
        overall: Option<u64>,
    ) -> ProviderInstanceSettings {
        ProviderInstanceSettings {
            id: id.to_string(),
            provider: id.to_string(),
            protocol: protocol.to_string(),
            endpoint: endpoint.map(str::to_string),
            credential_ref: None,
            model: "kira/deepseek-v4-flash-free".to_string(),
            scenario: None,
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: overall,
            max_output_tokens: None,
        }
    }

    fn config(instances: Vec<ProviderInstanceSettings>, cap: u64, route: &str) -> ProviderConfig {
        ProviderConfig {
            config_version: 1,
            default_instance: None,
            instances,
            gateway: GatewaySettings {
                max_request_duration_ms: cap,
                ..GatewaySettings::default()
            },
            cost: Default::default(),
            agent: AgentSettings {
                model_route: route.to_string(),
                ..AgentSettings::default()
            },
            loaded_files: Vec::new(),
        }
    }

    /// B5: the effective deadline is `min(overall_timeout_ms, cap)`, so the cap
    /// only stays out of the way while it is at or ABOVE the instance deadline.
    /// A cap below it silently overrides the configured deadline — the P40 defect
    /// that cut 28 healthy tasks at 120 s while the instances asked for 600 s.
    /// The benchmark harness runs cap 360000 against overall 300000 and must
    /// pass; the reverse must fail.
    #[test]
    fn provider_timeouts_reject_a_cap_below_the_configured_deadline() {
        // The pinned benchmark configuration: cap above the instance deadline.
        let benchmark = config(
            vec![instance("kira-main", "openrouter", None, Some(300_000))],
            360_000,
            "in_process",
        );
        assert_eq!(
            check_provider_timeouts(&benchmark).status,
            CheckStatus::Pass,
            "min(300000, 360000) is the deadline the operator asked for"
        );

        // The P40 defect: instances asked for 600 s, the cap cut everything at 120 s.
        let capped = config(
            vec![instance("kira-main", "openrouter", None, Some(600_000))],
            120_000,
            "in_process",
        );
        let check = check_provider_timeouts(&capped);
        assert_eq!(check.status, CheckStatus::Fail);
        assert!(check.detail.contains("600000"), "{}", check.detail);
        assert!(
            check
                .detail
                .contains("Raise gateway.max_request_duration_ms"),
            "the message must name the way to open the gate: {}",
            check.detail
        );

        // Equal: the configured deadline still applies, with no headroom. That is
        // a latent hazard, not a live misconfiguration, so it must not fail.
        let equal = config(
            vec![instance("kira-main", "openrouter", None, Some(120_000))],
            120_000,
            "in_process",
        );
        assert_eq!(check_provider_timeouts(&equal).status, CheckStatus::Pass);
    }

    /// B1: a live provider on the default route with no router bound is the gate
    /// that only surfaced on the first model call. The doctor must name it and
    /// the way to open it.
    #[test]
    fn model_route_names_the_gate_and_its_remedy() {
        let live = config(
            vec![instance("kira-main", "openrouter", None, None)],
            120_000,
            "router",
        );
        let blocked = check_model_route(&live, &BTreeMap::new());
        assert_eq!(blocked.status, CheckStatus::Fail);
        for needle in [
            "live model provider requires the standalone router",
            "agent.model_route = \"in_process\"",
            "WIND_ROUTER_URL",
        ] {
            assert!(blocked.detail.contains(needle), "{}", blocked.detail);
        }
        // Naming the literal the runtime raises makes the two greppable
        // together: the check must not paraphrase it.
        assert_eq!(
            check_model_route(
                &live,
                &BTreeMap::from([(
                    "WIND_ROUTER_URL".to_string(),
                    "http://127.0.0.1:7".to_string()
                )])
            )
            .status,
            CheckStatus::Pass
        );
        assert_eq!(
            check_model_route(
                &config(
                    vec![instance("kira-main", "openrouter", None, None)],
                    120_000,
                    "in_process"
                ),
                &BTreeMap::new()
            )
            .status,
            CheckStatus::Pass
        );
        // A scripted-only deployment is exempt and must not be reported.
        assert_eq!(
            check_model_route(
                &config(
                    vec![instance("scripted-main", "scripted", None, None)],
                    120_000,
                    "router"
                ),
                &BTreeMap::new()
            )
            .status,
            CheckStatus::Skip
        );
    }

    /// B2: `config/policy.toml` is the source of truth, so a declared
    /// allowlist decides what the broker allows and the doctor says so.
    #[test]
    fn network_allowlist_comes_from_policy_toml() {
        let workspace = tempfile::tempdir().expect("temp workspace");
        let config_dir = workspace.path().join("config");
        std::fs::create_dir_all(&config_dir).expect("config dir");
        std::fs::write(
            config_dir.join("policy.toml"),
            "version = 1\n\n[network]\nprovider_domains = [\"kiraai.vn\"]\n",
        )
        .expect("policy.toml");

        let policy = effective_network_policy(workspace.path()).expect("policy resolves");
        assert_eq!(policy.provider_domains, vec!["kiraai.vn".to_string()]);

        let allowed = check_network(
            &policy,
            &[instance(
                "kira-main",
                "openrouter",
                Some("https://kiraai.vn/api/v1"),
                None,
            )],
        );
        assert_eq!(allowed.status, CheckStatus::Pass);
        assert!(
            allowed
                .detail
                .contains("config/policy.toml [network] provider_domains"),
            "{}",
            allowed.detail
        );

        let refused = check_network(
            &policy,
            &[instance(
                "openai-main",
                "openrouter",
                Some("https://api.openai.com/v1"),
                None,
            )],
        );
        assert_eq!(refused.status, CheckStatus::Fail);
        assert!(
            refused.detail.contains("api.openai.com"),
            "{}",
            refused.detail
        );
        assert!(
            refused.detail.contains("[network].provider_domains"),
            "the check must carry the remedy: {}",
            refused.detail
        );
    }

    /// B2: a workspace with no `[network]` still gets the built-in allowlist,
    /// and the doctor says which of the two it is reporting.
    #[test]
    fn absent_network_section_reports_the_builtin_allowlist() {
        let workspace = tempfile::tempdir().expect("temp workspace");
        std::fs::create_dir_all(workspace.path().join("config")).expect("config dir");
        std::fs::write(workspace.path().join("config/policy.toml"), "version = 1\n")
            .expect("policy.toml");
        let policy = effective_network_policy(workspace.path()).expect("policy resolves");
        let check = check_network(
            &policy,
            &[instance(
                "kira-main",
                "openrouter",
                Some("https://kiraai.vn/api/v1"),
                None,
            )],
        );
        assert_eq!(check.status, CheckStatus::Pass);
        assert!(
            check
                .detail
                .contains("built-in default (no [network] in policy.toml)"),
            "{}",
            check.detail
        );
    }

    /// The Phase B gate: `wind doctor --why-denied` answers the question with
    /// the remedy attached.
    #[test]
    fn why_denied_answers_with_the_remedy() {
        let policy = PolicyConfig::from_toml(
            "version = 1\n\n[network]\nprovider_domains = [\"kiraai.vn\"]\n",
        )
        .expect("policy parses")
        .network;
        let denied = check_why_denied("api.openai.com", &policy);
        assert_eq!(denied.status, CheckStatus::Fail);
        assert!(
            denied.detail.contains("[network].provider_domains")
                && denied.detail.contains("agent.model_route = \"in_process\""),
            "{}",
            denied.detail
        );
        let allowed = check_why_denied("https://api.kiraai.vn/api/v1", &policy);
        assert_eq!(allowed.status, CheckStatus::Pass);
    }
}
