//! Capability verdicts: what a probe measured, sorted into what works,
//! what an edition withheld, and what raised.
//!
//! Four gate shapes have to stay apart, and the whole point of this module is
//! that they are not merged. Measured on free 21.0.4.5, the distinctions are:
//! member is `None` (calling raises), the call returns falsy, the call returns
//! `null`, and the call raises a modal dialog that freezes Resolve. Collapsing any
//! two of those produces a wrong answer about the machine.

use serde::{Deserialize, Serialize};
use serde_json::Value;
/// One probe result for a single operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpResult {
    pub op: String,
    /// True when the call returned at all. A gated function usually returns
    /// `None`/`False` rather than raising, so `reached` alone is not enough.
    pub reached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl OpResult {
    /// A member-presence probe reports `{"present": bool, "type": ...}`.
    ///
    /// Presence is the verdict for those, because a Studio-gated member comes
    /// back as a `None` attribute: calling it raises, and a plain falsy check
    /// would file it as "worked".
    fn presence(&self) -> Option<bool> {
        self.value.as_ref()?.get("present").and_then(Value::as_bool)
    }

    /// A payload that answers for itself with `{"ok": bool, ...}`.
    ///
    /// Most editing ops return a dict whose `ok` is the real verdict Ã¢â‚¬â€ an
    /// export that wrote nothing, a track that was not added Ã¢â‚¬â€ and a truthy
    /// dict would file every one of those as working.
    fn reported_ok(&self) -> Option<bool> {
        self.value.as_ref()?.get("ok").and_then(Value::as_bool)
    }

    /// Reached and did something real.
    pub fn works(&self) -> bool {
        if !self.reached {
            return false;
        }
        if let Some(reported) = self.reported_ok() {
            return reported;
        }
        match self.presence() {
            Some(true) => true,
            Some(false) => false,
            None => !matches!(self.value, Some(Value::Null) | Some(Value::Bool(false))),
        }
    }

    /// A presence probe that found nothing to probe.
    ///
    /// `{"present": false, "type": "NoTimeline"}` means the project had no
    /// current timeline, not that the edition withheld a member. Filing it as
    /// gated would repeat the exact confusion this crate's compatibility notes
    /// are about.
    fn has_no_timeline(&self) -> bool {
        self.value
            .as_ref()
            .and_then(|value| value.get("type"))
            .and_then(Value::as_str)
            == Some("NoTimeline")
    }

    /// Reached, but the member is not offered or the call returned nothing Ã¢â‚¬â€
    /// the shape an edition gate takes.
    pub fn gated(&self) -> bool {
        self.reached && !self.works() && !self.has_no_timeline()
    }
}

/// The full capability matrix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    #[serde(default)]
    pub read: Vec<OpResult>,
    #[serde(default)]
    pub write: Vec<OpResult>,
    #[serde(default)]
    pub studio_suspects: Vec<OpResult>,
    /// `EXPORT_*` constant values, keyed by the bridge's format name.
    ///
    /// Not an `OpResult` list: this is a lookup, not a verdict. Resolve adds and
    /// drops export types between releases, so the agent has to read which ones
    /// this build defines rather than assume from the bridge's own map.
    #[serde(default)]
    pub constants: std::collections::BTreeMap<String, Option<i64>>,
}

/// Operations in `group` that were reached and did something.
pub fn working(group: &[OpResult]) -> Vec<&str> {
    group
        .iter()
        .filter(|result| result.works())
        .map(|result| result.op.as_str())
        .collect()
}

/// Operations in `group` that were reached but returned nothing Ã¢â‚¬â€ the shape a
/// Studio-gated call takes.
pub fn gated(group: &[OpResult]) -> Vec<&str> {
    group
        .iter()
        .filter(|result| result.gated())
        .map(|result| result.op.as_str())
        .collect()
}

/// Operations in `group` that raised.
pub fn failed(group: &[OpResult]) -> Vec<&str> {
    group
        .iter()
        .filter(|result| !result.reached)
        .map(|result| result.op.as_str())
        .collect()
}

/// A human-readable verdict per group: what works, what is gated, what raised.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityReport {
    pub works: Vec<String>,
    pub gated: Vec<String>,
    pub failed: Vec<String>,
    /// Why each failed op raised. "Raised" alone cannot tell a gated call from
    /// a bug in the probe, so the reason travels with the verdict.
    #[serde(default)]
    pub errors: std::collections::BTreeMap<String, String>,
}

impl CapabilityReport {
    fn from(group: &[OpResult]) -> Self {
        Self {
            works: group
                .iter()
                .filter(|r| r.works())
                .map(|r| r.op.clone())
                .collect(),
            gated: group
                .iter()
                .filter(|r| r.gated())
                .map(|r| r.op.clone())
                .collect(),
            failed: group
                .iter()
                .filter(|r| !r.reached)
                .map(|r| r.op.clone())
                .collect(),
            errors: group
                .iter()
                .filter_map(|r| r.error.as_ref().map(|e| (r.op.clone(), e.clone())))
                .collect(),
        }
    }
}

/// The full picture across all three groups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilitySummary {
    pub read: CapabilityReport,
    pub write: CapabilityReport,
    pub studio_suspects: CapabilityReport,
}

impl CapabilitySummary {
    /// True when nothing in any group is usable Ã¢â‚¬â€ the bridge is up but this
    /// install serves nothing an agent needs.
    pub fn is_empty(&self) -> bool {
        [self.read.works.is_empty(), self.write.works.is_empty()]
            .iter()
            .all(|empty| *empty)
    }
}

impl Capabilities {
    /// Split the matrix into per-group verdicts.
    pub fn summarise(&self) -> CapabilitySummary {
        CapabilitySummary {
            read: CapabilityReport::from(&self.read),
            write: CapabilityReport::from(&self.write),
            studio_suspects: CapabilityReport::from(&self.studio_suspects),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    /// A gated function returns None/False rather than raising, which is why
    /// `reached` alone cannot answer "is this available".
    #[test]
    fn a_falsy_return_is_distinguished_from_a_raise() {
        let gated = OpResult {
            op: "project.set_color_science".to_string(),
            reached: true,
            value: Some(Value::Bool(false)),
            error: None,
        };
        assert!(!gated.works());
        assert!(gated.gated());

        let raised = OpResult {
            op: "timeline.set_cdl".to_string(),
            reached: false,
            value: None,
            error: Some("TypeError".to_string()),
        };
        assert!(!raised.works());
        assert!(!raised.gated());

        let fine = OpResult {
            op: "project.name".to_string(),
            reached: true,
            value: Some(json!("reel_01")),
            error: None,
        };
        assert!(fine.works());
        assert!(!fine.gated());
    }

    /// A Studio-gated member arrives as a `None` attribute, so a presence probe
    /// is the only honest way to classify it.
    #[test]
    fn a_member_presence_probe_uses_presence_not_truthiness() {
        let offered = OpResult {
            op: "resolve.get_media_storage".into(),
            reached: true,
            value: Some(json!({ "present": true, "type": "builtin_function_or_method" })),
            error: None,
        };
        assert!(offered.works());
        assert!(!offered.gated());

        // A truthy-looking value must still be gated when presence is false.
        let withheld = OpResult {
            op: "resolve.ui_manager".into(),
            reached: true,
            value: Some(json!({ "present": false, "type": "NoneType" })),
            error: None,
        };
        assert!(!withheld.works());
        assert!(withheld.gated());
    }

    #[test]
    fn the_matrix_sorts_into_working_gated_and_failed() {
        let group = vec![
            OpResult {
                op: "a".into(),
                reached: true,
                value: Some(json!(1)),
                error: None,
            },
            OpResult {
                op: "b".into(),
                reached: true,
                value: Some(Value::Null),
                error: None,
            },
            OpResult {
                op: "c".into(),
                reached: false,
                value: None,
                error: Some("boom".into()),
            },
        ];
        let caps = Capabilities {
            read: group,
            write: vec![],
            studio_suspects: vec![],
            constants: Default::default(),
        };
        assert_eq!(working(&caps.read), vec!["a"]);
        assert_eq!(gated(&caps.read), vec!["b"]);
        assert_eq!(failed(&caps.read), vec!["c"]);

        // The summary carries the same split in owned form, which is what the
        // agent reports to an operator.
        let summary = caps.summarise();
        assert_eq!(summary.read.works, vec!["a".to_string()]);
        assert_eq!(summary.read.gated, vec!["b".to_string()]);
        assert_eq!(summary.read.failed, vec!["c".to_string()]);
        assert!(!summary.is_empty());
    }

    #[test]
    fn a_summary_with_nothing_usable_reports_empty() {
        let caps = Capabilities {
            read: vec![OpResult {
                op: "a".into(),
                reached: true,
                value: Some(Value::Null),
                error: None,
            }],
            write: vec![OpResult {
                op: "b".into(),
                reached: false,
                value: None,
                error: Some("boom".into()),
            }],
            studio_suspects: vec![],
            constants: Default::default(),
        };
        assert!(caps.summarise().is_empty());
    }

    /// Most editing ops answer `{"ok": false, ...}` on a legitimate no-op. A
    /// truthiness check would call every one of them working, which is the same
    /// class of misreport as filing a gated member as usable.
    #[test]
    fn a_payload_that_reports_its_own_ok_is_believed() {
        let refused = OpResult {
            op: "timeline.export_edl".to_string(),
            reached: true,
            value: Some(json!({ "ok": false, "path": "C:/probe.edl" })),
            error: None,
        };
        assert!(!refused.works());
        assert!(refused.gated(), "no reason to call it a hard failure");

        let honoured = OpResult {
            op: "timeline.export_drt".to_string(),
            reached: true,
            value: Some(json!({ "ok": true, "path": "C:/probe.drt" })),
            error: None,
        };
        assert!(honoured.works());
        assert!(!honoured.gated());
    }

    #[test]
    fn a_probe_with_nothing_to_probe_is_not_an_edition_gate() {
        let empty = OpResult {
            op: "timeline.get_track_count".to_string(),
            reached: true,
            value: Some(json!({ "present": false, "type": "NoTimeline" })),
            error: None,
        };
        assert!(!empty.works());
        // The project simply had no timeline. Reporting this as an edition gate
        // would point an operator at a licence problem they do not have.
        assert!(!empty.gated());

        // A real gate on the same op looks different and must still land as one.
        let withheld = OpResult {
            op: "timeline.get_track_count".to_string(),
            reached: true,
            value: Some(json!({ "present": false, "type": "NoneType" })),
            error: None,
        };
        assert!(withheld.gated());
    }
}
