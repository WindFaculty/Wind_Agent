//! One-time approval tokens (SEC-G3-003, DES-G3-004).
//!
//! A token is a 128-bit random value bound to `{session_id, turn_id,
//! tool_call_id, action_hash}`. It can be consumed once; turn end or cancel
//! expires every remaining token of that turn. Verification returns
//! `approval_invalid` for unknown, used or mismatched tokens and
//! `approval_expired` for tokens invalidated with [`ApprovalTokens::invalidate_turn`].

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use windagent_types::ErrorCode;

use windagent_agent_api::wire::WireCode;

/// Why an approval token was not issued or not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    Invalid,
    Expired,
    Internal,
}

/// Opaque hex token handed to the bridge and returned in `permission/respond`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ApprovalToken(String);

impl ApprovalToken {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ApprovalToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Pending,
    Consumed,
    Expired,
}

#[derive(Debug)]
struct Entry {
    session_id: String,
    turn_id: String,
    tool_call_id: String,
    action_hash: [u8; 32],
    state: State,
}

/// Thread-safe registry of outstanding approval tokens.
#[derive(Debug, Default)]
pub struct ApprovalTokens {
    entries: Mutex<HashMap<String, Entry>>,
}

impl ApprovalTokens {
    /// Mint a token bound to exactly one action in one turn.
    ///
    /// Returns a typed error instead of panicking when the OS random source
    /// fails; an unpredictable token is a security requirement.
    pub fn mint(
        &self,
        session_id: &str,
        turn_id: &str,
        tool_call_id: &str,
        action_hash: &[u8; 32],
    ) -> Result<ApprovalToken, TokenError> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| TokenError::Internal)?;
        let token = hex(&bytes);
        let mut entries = self.entries.lock().map_err(|_| TokenError::Internal)?;
        entries.insert(
            token.clone(),
            Entry {
                session_id: session_id.to_string(),
                turn_id: turn_id.to_string(),
                tool_call_id: tool_call_id.to_string(),
                action_hash: *action_hash,
                state: State::Pending,
            },
        );
        Ok(ApprovalToken(token))
    }

    /// Checks the binding and state without consuming a pending token.
    /// Used when the pending waiter is already gone so an expired turn token
    /// still reports `approval_expired` without spending a live token.
    pub fn check(
        &self,
        token: &str,
        session_id: &str,
        turn_id: &str,
        tool_call_id: &str,
        action_hash: &[u8; 32],
    ) -> Result<(), TokenError> {
        let entries = self.entries.lock().map_err(|_| TokenError::Internal)?;
        let Some(entry) = entries.get(token) else {
            return Err(TokenError::Invalid);
        };
        if entry.session_id != session_id
            || entry.turn_id != turn_id
            || entry.tool_call_id != tool_call_id
            || entry.action_hash != *action_hash
        {
            return Err(TokenError::Invalid);
        }
        match entry.state {
            State::Consumed => Err(TokenError::Invalid),
            State::Expired => Err(TokenError::Expired),
            State::Pending => Ok(()),
        }
    }

    /// Verify the binding, then consume the token. A token that was already
    /// used, is unknown, or was presented for another action is invalid.
    pub fn verify_and_consume(
        &self,
        token: &str,
        session_id: &str,
        turn_id: &str,
        tool_call_id: &str,
        action_hash: &[u8; 32],
    ) -> Result<(), TokenError> {
        let mut entries = self.entries.lock().map_err(|_| TokenError::Internal)?;
        let Some(entry) = entries.get_mut(token) else {
            return Err(TokenError::Invalid);
        };
        if entry.session_id != session_id
            || entry.turn_id != turn_id
            || entry.tool_call_id != tool_call_id
            || entry.action_hash != *action_hash
        {
            return Err(TokenError::Invalid);
        }
        match entry.state {
            State::Consumed => Err(TokenError::Invalid),
            State::Expired => Err(TokenError::Expired),
            State::Pending => {
                entry.state = State::Consumed;
                Ok(())
            }
        }
    }

    /// Expire every pending token of a turn (turn end or cancel).
    pub fn invalidate_turn(&self, turn_id: &str) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        for entry in entries.values_mut() {
            if entry.turn_id == turn_id && entry.state == State::Pending {
                entry.state = State::Expired;
            }
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

impl WireCode for TokenError {
    fn error_code(&self) -> ErrorCode {
        match self {
            Self::Invalid => ErrorCode::ApprovalInvalid,
            Self::Expired => ErrorCode::ApprovalExpired,
            Self::Internal => ErrorCode::Internal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: [u8; 32] = [7u8; 32];

    fn mint(tokens: &ApprovalTokens, turn: &str) -> ApprovalToken {
        tokens
            .mint("session-1", turn, "call-1", &HASH)
            .expect("mint token")
    }

    #[test]
    fn token_is_128_bits_of_hex_and_single_use() {
        let tokens = ApprovalTokens::default();
        let token = mint(&tokens, "turn-1");
        assert_eq!(token.as_str().len(), 32);
        assert!(token.as_str().chars().all(|c| c.is_ascii_hexdigit()));

        assert_eq!(
            tokens.verify_and_consume(token.as_str(), "session-1", "turn-1", "call-1", &HASH),
            Ok(())
        );
        assert_eq!(
            tokens.verify_and_consume(token.as_str(), "session-1", "turn-1", "call-1", &HASH),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn token_is_bound_to_the_action_and_identifiers() {
        let tokens = ApprovalTokens::default();
        let token = mint(&tokens, "turn-1");
        assert_eq!(
            tokens.verify_and_consume(token.as_str(), "session-1", "turn-1", "call-1", &[8u8; 32]),
            Err(TokenError::Invalid)
        );
        assert_eq!(
            tokens.verify_and_consume(token.as_str(), "session-2", "turn-1", "call-1", &HASH),
            Err(TokenError::Invalid)
        );
        assert_eq!(
            tokens.verify_and_consume(token.as_str(), "session-1", "turn-2", "call-1", &HASH),
            Err(TokenError::Invalid)
        );
        assert_eq!(
            tokens.verify_and_consume(token.as_str(), "session-1", "turn-1", "call-2", &HASH),
            Err(TokenError::Invalid)
        );
        // A failed attempt does not consume the token.
        assert_eq!(
            tokens.verify_and_consume(token.as_str(), "session-1", "turn-1", "call-1", &HASH),
            Ok(())
        );
    }

    #[test]
    fn unknown_and_expired_tokens_are_rejected() {
        let tokens = ApprovalTokens::default();
        assert_eq!(
            tokens.verify_and_consume("deadbeef", "session-1", "turn-1", "call-1", &HASH),
            Err(TokenError::Invalid)
        );

        let token = mint(&tokens, "turn-1");
        let other = mint(&tokens, "turn-2");
        tokens.invalidate_turn("turn-1");
        assert_eq!(
            tokens.verify_and_consume(token.as_str(), "session-1", "turn-1", "call-1", &HASH),
            Err(TokenError::Expired)
        );
        assert_eq!(
            tokens.verify_and_consume(other.as_str(), "session-1", "turn-2", "call-1", &HASH),
            Ok(())
        );
    }
}
