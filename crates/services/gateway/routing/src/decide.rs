use std::collections::HashSet;

use serde::Serialize;

use crate::{CallerKind, Condition, Config, Mode, ModelRef, Otherwise, Strength, TaskKind};

/// What is known about one turn before a model is called.
#[derive(Clone, Copy, Debug)]
pub struct TurnFacts<'a> {
    pub caller: CallerKind,
    pub task_kind: TaskKind,
    /// Prompt and context that `contains` rules search.
    pub text: &'a str,
    pub estimated_tokens: u64,
    pub strength: Strength,
}

/// Why the first candidate is first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cause {
    /// The rule at this index, counted from 0.
    Rule { index: usize },
    /// The single model of `otherwise`.
    OtherwiseModel,
    /// `used` is stronger than `wanted` when the wanted tier had nothing usable.
    Tier { wanted: Strength, used: Strength },
    /// Only the fallback models were left.
    Fallback,
    /// Nothing that is configured can be used.
    NoModel,
    /// The automatic model is turned off.
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Models to try in this order, each usable and listed once.
    pub candidates: Vec<ModelRef>,
    pub cause: Cause,
}

pub fn decide(
    config: &Config,
    turn: &TurnFacts<'_>,
    usable: impl Fn(&ModelRef) -> bool,
) -> Decision {
    if !config.enabled {
        return Decision {
            candidates: Vec::new(),
            cause: Cause::Disabled,
        };
    }
    let mut chosen = Chosen {
        usable: &usable,
        candidates: Vec::new(),
        seen: HashSet::new(),
    };
    let mut cause = None;
    if config.mode == Mode::Rules {
        let text = turn.text.to_lowercase();
        let first = config.rules.iter().enumerate().find(|(_, rule)| {
            rule.enabled && matches(&rule.when, turn, &text) && usable(&rule.model_ref)
        });
        if let Some((index, rule)) = first {
            chosen.add(&rule.model_ref);
            cause = Some(Cause::Rule { index });
        } else if let Otherwise::Model { model_ref } = &config.otherwise
            && chosen.add(model_ref)
        {
            cause = Some(Cause::OtherwiseModel);
        }
    }
    let by_tier = config.mode == Mode::Tiers || config.otherwise == Otherwise::Tiers;
    if cause.is_none() && by_tier {
        let tiers = &config.tiers;
        for (used, models) in [
            (Strength::Light, &tiers.light),
            (Strength::Standard, &tiers.standard),
            (Strength::Strong, &tiers.strong),
        ] {
            if used < turn.strength {
                continue;
            }
            for model in models {
                if chosen.add(model) && cause.is_none() {
                    cause = Some(Cause::Tier {
                        wanted: turn.strength,
                        used,
                    });
                }
            }
        }
    }
    for model in &config.tiers.fallback {
        if chosen.add(model) && cause.is_none() {
            cause = Some(Cause::Fallback);
        }
    }
    Decision {
        candidates: chosen.candidates,
        cause: cause.unwrap_or(Cause::NoModel),
    }
}

struct Chosen<'a, F> {
    usable: &'a F,
    candidates: Vec<ModelRef>,
    seen: HashSet<ModelRef>,
}

impl<F: Fn(&ModelRef) -> bool> Chosen<'_, F> {
    /// `true` when the model was added now.
    fn add(&mut self, model: &ModelRef) -> bool {
        let new = (self.usable)(model) && self.seen.insert(model.clone());
        if new {
            self.candidates.push(model.clone());
        }
        new
    }
}

/// `text` is the turn's text in lower case.
fn matches(condition: &Condition, turn: &TurnFacts<'_>, text: &str) -> bool {
    match condition {
        Condition::Caller { caller } => *caller == turn.caller,
        Condition::TaskKind { task_kind } => *task_kind == turn.task_kind,
        Condition::Contains { text: needle } => {
            !needle.trim().is_empty() && text.contains(&needle.to_lowercase())
        }
        Condition::TokensOver { tokens } => turn.estimated_tokens > *tokens,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Rule, Tiers};

    fn model(id: &str) -> ModelRef {
        ModelRef::new("p", id)
    }

    fn models(ids: &[&str]) -> Vec<ModelRef> {
        ids.iter().map(|id| model(id)).collect()
    }

    fn rule(when: Condition, id: &str) -> Rule {
        Rule {
            enabled: true,
            when,
            model_ref: model(id),
        }
    }

    fn contains(text: &str) -> Condition {
        Condition::Contains {
            text: text.to_owned(),
        }
    }

    fn config(mode: Mode) -> Config {
        Config {
            enabled: true,
            mode,
            tiers: Tiers {
                light: models(&["l1", "l2"]),
                standard: models(&["s1", "l1"]),
                strong: models(&["x1"]),
                fallback: models(&["f1", "x1"]),
            },
            ..Config::default()
        }
    }

    fn turn(text: &str, strength: Strength) -> TurnFacts<'_> {
        TurnFacts {
            caller: CallerKind::Worker,
            task_kind: TaskKind::Code,
            text,
            estimated_tokens: 1000,
            strength,
        }
    }

    fn run(config: &Config, turn: &TurnFacts<'_>, broken: &[&str]) -> (Vec<String>, Cause) {
        let decision = decide(config, turn, |m| !broken.contains(&m.model_id.as_str()));
        let ids = decision.candidates.into_iter().map(|m| m.model_id);
        (ids.collect(), decision.cause)
    }

    fn tier(wanted: Strength, used: Strength) -> Cause {
        Cause::Tier { wanted, used }
    }

    #[test]
    fn a_tier_is_followed_by_stronger_ones_and_the_fallback_without_repeats() {
        use Strength::{Light, Standard, Strong};
        let config = config(Mode::Tiers);
        let (ids, cause) = run(&config, &turn("", Light), &[]);
        assert_eq!(ids, ["l1", "l2", "s1", "x1", "f1"]);
        assert_eq!(cause, tier(Light, Light));
        let (ids, cause) = run(&config, &turn("", Standard), &["s1", "l1"]);
        assert_eq!(ids, ["x1", "f1"]);
        assert_eq!(cause, tier(Standard, Strong));
        let (ids, cause) = run(&config, &turn("", Strong), &["x1"]);
        assert_eq!((ids, cause), (vec!["f1".to_owned()], Cause::Fallback));
        let all = ["l1", "l2", "s1", "x1", "f1"];
        assert_eq!(
            run(&config, &turn("", Light), &all),
            (vec![], Cause::NoModel)
        );
    }

    #[test]
    fn the_first_usable_matching_rule_wins() {
        let mut config = config(Mode::Rules);
        config.rules = vec![
            Rule {
                enabled: false,
                ..rule(contains("lỗi"), "off")
            },
            rule(
                Condition::Caller {
                    caller: CallerKind::Main,
                },
                "main",
            ),
            rule(contains("SỬA LỖI"), "broken"),
            rule(
                Condition::TaskKind {
                    task_kind: TaskKind::Code,
                },
                "code",
            ),
            rule(Condition::TokensOver { tokens: 500 }, "long"),
        ];
        let turn = turn("Giúp mình sửa lỗi này", Strength::Light);
        let (ids, cause) = run(&config, &turn, &[]);
        assert_eq!(
            (ids[0].as_str(), cause),
            ("broken", Cause::Rule { index: 2 })
        );
        let (ids, cause) = run(&config, &turn, &["broken"]);
        assert_eq!(ids, ["code", "f1", "x1"]);
        assert_eq!(cause, Cause::Rule { index: 3 });
        let (_, cause) = run(&config, &turn, &["broken", "code"]);
        assert_eq!(cause, Cause::Rule { index: 4 });
    }

    #[test]
    fn tokens_over_is_strict() {
        let mut config = config(Mode::Rules);
        config.rules = vec![rule(Condition::TokensOver { tokens: 1000 }, "long")];
        let (_, cause) = run(&config, &turn("", Strength::Strong), &[]);
        assert_eq!(cause, tier(Strength::Strong, Strength::Strong));
    }

    #[test]
    fn otherwise_is_a_model_or_the_tiers() {
        let mut config = config(Mode::Rules);
        let facts = turn("", Strength::Standard);
        let (ids, _) = run(&config, &facts, &[]);
        assert_eq!(ids, ["s1", "l1", "x1", "f1"]);
        config.otherwise = Otherwise::Model {
            model_ref: model("one"),
        };
        let (ids, cause) = run(&config, &facts, &[]);
        assert_eq!(ids, ["one", "f1", "x1"]);
        assert_eq!(cause, Cause::OtherwiseModel);
        let (ids, cause) = run(&config, &facts, &["one"]);
        assert_eq!(
            (ids, cause),
            (vec!["f1".into(), "x1".into()], Cause::Fallback)
        );
    }

    #[test]
    fn turned_off_means_no_candidates() {
        let config = Config::default();
        assert_eq!(
            run(&config, &turn("", Strength::Light), &[]),
            (vec![], Cause::Disabled)
        );
    }
}
