use std::collections::HashSet;

use crate::{Condition, Config, ModelRef, Otherwise};

pub const MAX_RULES: usize = 50;
pub const MAX_TIER_MODELS: usize = 20;
const MAX_TEXT_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Such as `rules[2].when.text`.
    pub field: String,
    /// In Vietnamese.
    pub message: &'static str,
}

/// Everything that keeps a configuration from being saved.
pub fn validate(config: &Config) -> Result<(), Vec<Problem>> {
    let mut problems = Vec::new();
    let mut report = |field: String, message| problems.push(Problem { field, message });

    let tiers = &config.tiers;
    for (name, models) in [
        ("light", &tiers.light),
        ("standard", &tiers.standard),
        ("strong", &tiers.strong),
        ("fallback", &tiers.fallback),
    ] {
        if models.len() > MAX_TIER_MODELS {
            report(format!("tiers.{name}"), "Danh sách quá dài.");
        }
        for (index, model) in models.iter().enumerate() {
            if let Some(message) = wrong_model(model) {
                report(format!("tiers.{name}[{index}]"), message);
            }
        }
    }

    if config.rules.len() > MAX_RULES {
        report("rules".to_owned(), "Quá nhiều luật.");
    }
    let mut seen = HashSet::new();
    for (index, rule) in config.rules.iter().enumerate() {
        if let Some(message) = wrong_model(&rule.model_ref) {
            report(format!("rules[{index}].model_ref"), message);
        }
        if let Condition::Contains { text } = &rule.when {
            let field = format!("rules[{index}].when.text");
            if text.trim().is_empty() {
                report(field, "Chữ cần tìm đang trống.");
            } else if text.chars().count() > MAX_TEXT_CHARS {
                report(field, "Chữ cần tìm quá dài.");
            }
        }
        // The same condition with another model is a stand-in, not a repeat.
        let key = match &rule.when {
            Condition::Caller { caller } => format!("caller {caller:?}"),
            Condition::TaskKind { task_kind } => format!("task {task_kind:?}"),
            Condition::Contains { text } => format!("contains {}", text.to_lowercase()),
            Condition::TokensOver { tokens } => format!("tokens {tokens}"),
        };
        if !seen.insert((key, &rule.model_ref)) {
            report(
                format!("rules[{index}]"),
                "Luật này trùng với một luật ở trên.",
            );
        }
    }

    if let Otherwise::Model { model_ref } = &config.otherwise
        && let Some(message) = wrong_model(model_ref)
    {
        report("otherwise.model_ref".to_owned(), message);
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

fn wrong_model(model: &ModelRef) -> Option<&'static str> {
    if model.provider_id.is_empty() || model.model_id.is_empty() {
        Some("Chưa chọn model.")
    } else if model.model_id == "auto" && model.provider_id == "auto" {
        Some("Không thể chọn chính chế độ Auto.")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Rule, Tiers};

    fn rule(text: &str, id: &str) -> Rule {
        Rule {
            enabled: true,
            when: Condition::Contains {
                text: text.to_owned(),
            },
            model_ref: ModelRef::new("p", id),
        }
    }

    #[test]
    fn problems_name_their_field() {
        let config = Config {
            tiers: Tiers {
                light: vec![ModelRef::new("p", "m"); MAX_TIER_MODELS + 1],
                strong: vec![ModelRef::new("auto", "auto")],
                ..Tiers::default()
            },
            rules: vec![
                rule("Đỏ", "a"),
                rule(" ", "a"),
                rule("đỏ", "a"),
                rule("đỏ", "b"),
            ],
            otherwise: Otherwise::Model {
                model_ref: ModelRef::new("p", ""),
            },
            ..Config::default()
        };
        let fields: Vec<_> = validate(&config)
            .unwrap_err()
            .into_iter()
            .map(|problem| problem.field)
            .collect();
        assert_eq!(
            fields,
            [
                "tiers.light",
                "tiers.strong[0]",
                "rules[1].when.text",
                "rules[2]",
                "otherwise.model_ref"
            ]
        );

        let many = Config {
            rules: (0..=MAX_RULES).map(|n| rule(&n.to_string(), "a")).collect(),
            ..Config::default()
        };
        assert_eq!(validate(&many).unwrap_err()[0].field, "rules");
        assert_eq!(validate(&Config::default()), Ok(()));
    }

    #[test]
    fn a_config_survives_being_saved() {
        let config = Config {
            enabled: true,
            rules: vec![rule("a", "b")],
            ..Config::default()
        };
        let text = serde_json::to_string(&config).unwrap();
        assert!(text.contains(r#""kind":"contains""#));
        assert_eq!(serde_json::from_str::<Config>(&text).unwrap(), config);
    }
}
