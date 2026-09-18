//! Honest isolation profiles (WA09.P1).
//!
//! Not every workload can run under AppContainer, and a second account on the
//! same host is not a security boundary. A profile states its real strength; an
//! admission decision allows autonomous arbitrary-code execution only under a
//! genuine OS/service boundary. Otherwise evolution runs in a restricted mode
//! and says so — it never advertises weak isolation as strong.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

string_enum!(
    /// How strong the isolation actually is.
    IsolationStrength {
        Weak => "WEAK",
        Strong => "STRONG",
    }
);

/// A measured description of the boundary a beta candidate runs behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsolationProfile {
    pub strength: IsolationStrength,
    pub mechanism: String,
    pub same_user: bool,
    pub same_machine: bool,
    pub notes: String,
}

impl IsolationProfile {
    /// Same user account and workspace-level separation only: a real convenience
    /// boundary, not a security one.
    pub fn weak(mechanism: impl Into<String>, same_user: bool, same_machine: bool) -> Self {
        Self {
            strength: IsolationStrength::Weak,
            mechanism: mechanism.into(),
            same_user,
            same_machine,
            notes: "weak isolation: not an OS security boundary; no autonomous arbitrary code"
                .to_string(),
        }
    }

    /// A separate VM, identity or enforced service sandbox.
    pub fn strong(mechanism: impl Into<String>) -> Self {
        Self {
            strength: IsolationStrength::Strong,
            mechanism: mechanism.into(),
            same_user: false,
            same_machine: false,
            notes: "strong isolation: OS or service boundary enforced".to_string(),
        }
    }

    /// Only a strong profile may run arbitrary generated code autonomously.
    pub fn supports_autonomous_arbitrary_code(&self) -> bool {
        self.strength == IsolationStrength::Strong
    }

    pub fn admission(&self) -> IsolationAdmission {
        if self.supports_autonomous_arbitrary_code() {
            IsolationAdmission {
                autonomous_arbitrary_code: true,
                mode: "ISOLATED".to_string(),
                reason: self.notes.clone(),
            }
        } else {
            IsolationAdmission {
                autonomous_arbitrary_code: false,
                mode: "RESTRICTED".to_string(),
                reason: self.notes.clone(),
            }
        }
    }
}

/// What the isolation profile permits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsolationAdmission {
    pub autonomous_arbitrary_code: bool,
    pub mode: String,
    pub reason: String,
}

impl IsolationAdmission {
    pub fn is_restricted(&self) -> bool {
        !self.autonomous_arbitrary_code
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_user_is_never_advertised_as_strong() {
        let profile = IsolationProfile::weak("worktree + separate data dir", true, true);
        assert_eq!(profile.strength, IsolationStrength::Weak);
        let admission = profile.admission();
        assert!(admission.is_restricted());
        assert_eq!(admission.mode, "RESTRICTED");
    }

    #[test]
    fn a_strong_profile_admits_autonomous_code() {
        let profile = IsolationProfile::strong("separate VM");
        assert!(profile.admission().autonomous_arbitrary_code);
    }
}
