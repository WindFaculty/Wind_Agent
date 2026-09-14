//! Rust language pack (P17.4): extensions, test paths and test attributes.

use super::{Language, LanguagePack};

pub const RUST_PACK: LanguagePack = LanguagePack {
    language: Language::Rust,
    extensions: &["rs"],
    test_path_segments: &["tests"],
    test_attributes: &["test"],
};
