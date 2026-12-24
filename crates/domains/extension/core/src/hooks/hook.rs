//! One hook as both sources declare it, and its identity.

use std::collections::BTreeMap;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;
use windagent_extension_api::{HookKind, HookOnFailure, HookSource};

use windagent_text::sha256_hex;

/// The seven M3a hook events (DES-G5-109 / DES-G5-110).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookEvent {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    Stop,
    Interrupt,
    SessionEnd,
}

impl HookEvent {
    pub const ALL: [Self; 7] = [
        Self::SessionStart,
        Self::UserPromptSubmit,
        Self::PreToolUse,
        Self::PostToolUse,
        Self::Stop,
        Self::Interrupt,
        Self::SessionEnd,
    ];

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "SessionStart" => Some(Self::SessionStart),
            "UserPromptSubmit" => Some(Self::UserPromptSubmit),
            "PreToolUse" => Some(Self::PreToolUse),
            "PostToolUse" => Some(Self::PostToolUse),
            "Stop" => Some(Self::Stop),
            "Interrupt" => Some(Self::Interrupt),
            "SessionEnd" => Some(Self::SessionEnd),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::Stop => "Stop",
            Self::Interrupt => "Interrupt",
            Self::SessionEnd => "SessionEnd",
        }
    }

    #[must_use]
    pub const fn is_tool_event(self) -> bool {
        matches!(self, Self::PreToolUse | Self::PostToolUse)
    }

    #[must_use]
    pub const fn is_blockable(self) -> bool {
        matches!(self, Self::PreToolUse | Self::UserPromptSubmit)
    }

    /// Default and bounded timeout per event (DES-G5-110).
    #[must_use]
    pub fn timeout(self, configured_secs: Option<u64>) -> Duration {
        let (default_s, min_s, max_s) = match self {
            Self::SessionStart | Self::Stop => (30u64, 1u64, 600u64),
            Self::UserPromptSubmit | Self::PreToolUse | Self::PostToolUse => (60u64, 1u64, 600u64),
            Self::SessionEnd | Self::Interrupt => (1u64, 1u64, 3u64),
        };
        let seconds = configured_secs.unwrap_or(default_s).clamp(min_s, max_s);
        Duration::from_secs(seconds)
    }
}

/// Canonical normalized hook declaration used for hashing, listing, and execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedHook {
    pub source: HookSource,
    pub event: HookEvent,
    pub matcher: Option<String>,
    pub kind: HookKind,
    pub command: String,
    pub command_windows: Option<String>,
    pub timeout_secs: Option<u64>,
    pub on_failure: Option<HookOnFailure>,
}

impl NormalizedHook {
    /// Effective command executed on the current platform (DES-G5-110).
    #[must_use]
    pub fn effective_command(&self) -> &str {
        if cfg!(windows)
            && let Some(cmd_win) = self
                .command_windows
                .as_deref()
                .filter(|value| !value.trim().is_empty())
        {
            return cmd_win;
        }
        &self.command
    }

    /// Canonical JSON over the exact eight fields
    /// `{source, event, matcher, type, command, commandWindows, timeout, onFailure}`
    /// with absent fields omitted and keys sorted lexicographically
    /// (SEC-G5-003, DES-G5-109, DES-G5-010).
    #[must_use]
    pub fn canonical_json(&self) -> String {
        let mut fields: BTreeMap<&'static str, Value> = BTreeMap::new();
        fields.insert(
            "source",
            Value::String(match self.source {
                HookSource::Workspace => "workspace".to_string(),
                HookSource::Profile => "profile".to_string(),
            }),
        );
        fields.insert("event", Value::String(self.event.as_str().to_string()));
        if let Some(matcher) = &self.matcher {
            fields.insert("matcher", Value::String(matcher.clone()));
        }
        fields.insert(
            "type",
            Value::String(match self.kind {
                HookKind::Command => "command".to_string(),
            }),
        );
        fields.insert("command", Value::String(self.command.clone()));
        if let Some(command_windows) = &self.command_windows {
            fields.insert("commandWindows", Value::String(command_windows.clone()));
        }
        if let Some(timeout) = self.timeout_secs {
            fields.insert("timeout", Value::Number(timeout.into()));
        }
        if let Some(on_failure) = self.on_failure {
            fields.insert(
                "onFailure",
                Value::String(match on_failure {
                    HookOnFailure::Ignore => "ignore".to_string(),
                    HookOnFailure::Block => "block".to_string(),
                }),
            );
        }
        serde_json::to_string(&fields).unwrap_or_else(|_| "{}".to_string())
    }

    /// Lowercase hex SHA-256 of [`Self::canonical_json`].
    #[must_use]
    pub fn hook_id(&self) -> String {
        sha256_hex(self.canonical_json().as_bytes())
    }

    /// Checks whether this hook's matcher matches `tool_name` for tool events.
    /// Non-tool events ignore the matcher (DES-G5-109).
    pub fn matches_tool(&self, tool_name: Option<&str>) -> Result<bool, String> {
        if !self.event.is_tool_event() {
            return Ok(true);
        }
        let Some(pattern) = self.matcher.as_deref().map(str::trim) else {
            return Ok(true);
        };
        if pattern.is_empty() || pattern == "*" {
            return Ok(true);
        }
        let regex = Regex::new(pattern).map_err(|error| error.to_string())?;
        Ok(regex.is_match(tool_name.unwrap_or("")))
    }

    #[must_use]
    pub const fn on_failure_block(&self) -> bool {
        matches!(self.on_failure, Some(HookOnFailure::Block))
    }
}
