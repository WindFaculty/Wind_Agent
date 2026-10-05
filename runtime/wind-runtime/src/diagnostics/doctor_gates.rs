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
use wind_model::domain::RequestTimeouts;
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

/// B5/G1: the gateway clamps the request deadline to
/// `gateway.max_request_duration_ms` and applies it to the whole dispatch, so
/// the effective deadline is `min(overall_timeout_ms, cap)` (gateway.rs:296).
/// The cap therefore must stay AT OR ABOVE every instance deadline; a cap below
/// one wins the min() and silently overrides what the operator asked for — the
/// P40 defect, which cut 28 healthy tasks at 120 s while the instances wanted
/// 600 s. That direction is enforced in `clamp_check` below.
///
/// This paragraph previously concluded the opposite ("the per-request cap must
/// stay strictly below the instance deadline") and was wrong twice over: it
/// contradicted `clamp_check`'s own condition a hundred lines down in the same
/// file, and it reasoned about a `per_request` deadline that this config shape
/// does not have. Read `clamp_check` for the rule; this comment used to talk an
/// operator into configuring the one direction the gate rejects.
///
/// The second half of this gate is the reachability check (G1). A deadline that
/// never reaches the request is not a deadline, and a gate that only compared
/// numbers reported `[PASS]` on configuration that bound nothing. The agent's
/// `ModelRequest` carries `AgentConfig.timeouts`; this asks the composition root
/// what it actually resolved rather than re-reading the instance, so the check
/// and the runtime cannot disagree.
pub(crate) fn check_provider_timeouts(providers: &ProviderConfig) -> Check {
    let halves = [
        check_timeout_reachability(providers),
        clamp_check(providers),
    ];
    // Any failing half fails the gate, and every failing half is reported: a
    // deadline that never reaches the request and a cap that overrides it are
    // different diseases, and an operator fixing one still has to see the other.
    let failures: Vec<&str> = halves
        .iter()
        .filter(|check| check.status == CheckStatus::Fail)
        .map(|check| check.detail.as_str())
        .collect();
    if !failures.is_empty() {
        return Check {
            status: CheckStatus::Fail,
            detail: failures.join(" | "),
        };
    }
    Check {
        status: CheckStatus::Pass,
        detail: halves
            .iter()
            .map(|check| check.detail.as_str())
            .collect::<Vec<_>>()
            .join("; "),
    }
}

/// Does the agent's model resolve to an instance whose deadlines it can carry?
///
/// This detects the dead-configuration disease directly: the resolved timeouts
/// are all-`None` while the instance that owns the model declares specific
/// values. A field merely being *present* is not the test — the values have to
/// be the ones that reach the request.
fn check_timeout_reachability(providers: &ProviderConfig) -> Check {
    let (timeouts, source) = crate::composition::providers::agent_request_timeouts(providers);
    if timeouts != RequestTimeouts::default() {
        return Check {
            status: CheckStatus::Pass,
            detail: format!(
                "agent model \"{}\" resolves to instance {} and its timeouts reach the request",
                providers
                    .agent
                    .model
                    .as_deref()
                    .unwrap_or("<default instance model>"),
                source.as_deref().unwrap_or("<unknown>"),
            ),
        };
    }
    // Fail-closed: only report a disease when a real deadline was configured
    // and then lost. A configuration that never asked for specific timeouts is
    // using the built-in defaults on purpose, not misconfigured.
    let declaring: Vec<&wind_platform::configuration::ProviderInstanceSettings> = providers
        .instances
        .iter()
        .filter(|instance| {
            instance.connect_timeout_ms.is_some()
                || instance.first_token_timeout_ms.is_some()
                || instance.idle_timeout_ms.is_some()
                || instance.overall_timeout_ms.is_some()
        })
        .collect();
    if declaring.is_empty() {
        return Check {
            status: CheckStatus::Pass,
            detail: "no instance configures specific timeouts; the built-in defaults apply"
                .to_string(),
        };
    }
    Check {
        status: CheckStatus::Fail,
        detail: format!(
            "instance(s) {} configure specific timeouts, but the agent model \
             \"{}\" does not resolve to any of them, so the agent request carries no deadline and \
             every timeout falls back to the transport default instead. Point [agent] model at a \
             model declared by one of these instances, or move the timeouts onto the instance that \
             actually serves the agent model",
            declaring
                .iter()
                .map(|instance| instance.id.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            providers
                .agent
                .model
                .as_deref()
                .unwrap_or("<default instance model>"),
        ),
    }
}

/// The numeric half of [`check_provider_timeouts`]: `min(overall, cap)` and who
/// actually wins.
fn clamp_check(providers: &ProviderConfig) -> Check {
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

    /// G1: the doctor's `provider_timeouts` gate must be RED on configuration
    /// whose deadlines never reach the request, and GREEN once they are wired.
    ///
    /// This is the exact shape the benchmark harness ran: an instance declaring
    /// `first_token_timeout_ms` / `idle_timeout_ms` / `overall_timeout_ms`, and
    /// an `[agent] model` that no instance declares. Before G1 the gate only
    /// compared `overall_timeout_ms` against the cap, so it printed `[PASS]`
    /// while the agent request carried no deadline at all.
    #[test]
    fn provider_timeouts_fail_when_the_deadlines_never_reach_the_request() {
        let deadline_instance = || ProviderInstanceSettings {
            connect_timeout_ms: Some(15_000),
            first_token_timeout_ms: Some(300_000),
            idle_timeout_ms: Some(180_000),
            ..instance("kira-main", "openrouter", None, Some(300_000))
        };

        // DEAD: the instance declares a full set of deadlines but serves a
        // DIFFERENT model, so the deadlines cannot reach the agent's request.
        let mut dead = config(vec![deadline_instance()], 360_000, "in_process");
        dead.instances[0].model = "openai/gpt-4o-mini".to_string();
        dead.agent.model = Some("kira/deepseek-v4-flash-free".to_string());
        let check = check_provider_timeouts(&dead);
        assert_eq!(
            check.status,
            CheckStatus::Fail,
            "a deadline that never reaches the request is not a deadline: {}",
            check.detail
        );
        assert!(
            check.detail.contains("kira-main") && check.detail.contains("[agent] model"),
            "the message must name the instance and the remedy: {}",
            check.detail
        );

        // WIRED: the same instance and the same deadlines, with the instance now
        // declaring the model the agent asks for. The gate must be green.
        let mut wired = dead.clone();
        wired.instances[0].model = "kira/deepseek-v4-flash-free".to_string();
        let check = check_provider_timeouts(&wired);
        assert_eq!(
            check.status,
            CheckStatus::Pass,
            "the deadlines now reach the request: {}",
            check.detail
        );
        assert!(
            check.detail.contains("kira-main"),
            "a pass must still say which instance won: {}",
            check.detail
        );
    }

    /// G1 fail-closed is not a licence to fail a configuration that never asked
    /// for specific timeouts. The scripted fixtures (`p30_doctor_errors_debug`)
    /// declare no timeouts at all and must keep passing — using the transport
    /// defaults is a choice, not a disease.
    #[test]
    fn a_configuration_with_no_declared_timeouts_is_not_reported_as_broken() {
        let bare = config(
            vec![instance("scripted-main", "scripted", None, None)],
            120_000,
            "in_process",
        );
        let check = check_provider_timeouts(&bare);
        assert_eq!(
            check.status,
            CheckStatus::Pass,
            "no configured deadline is nothing to lose: {}",
            check.detail
        );
        assert!(
            check.detail.contains("built-in defaults"),
            "{}",
            check.detail
        );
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
