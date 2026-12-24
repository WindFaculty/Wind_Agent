//! What a read returns.

use windagent_types::SafeU64;

use crate::VersionToken;

/// Encoding of a text file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// Non-UTF-8 bytes decoded lossily as Windows-1252; read-only.
    Legacy,
}

/// Line ending style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    Lf,
    Crlf,
    Mixed,
}

/// Result of a read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadResult {
    Text(TextRead),
    /// Binary content: metadata only.
    Binary(BinaryRead),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRead {
    pub text: String,
    pub encoding: TextEncoding,
    pub eol: Eol,
    pub bom: bool,
    pub version: VersionToken,
    pub read_only: bool,
    pub total_lines: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryRead {
    pub size: SafeU64,
    pub version: VersionToken,
}
