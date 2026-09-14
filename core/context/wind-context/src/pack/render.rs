//! P19.1 deterministic rendering of a [`super::ContextPack`].
//!
//! The rendered text is what enters the model context. It has a stable header,
//! a fixed section order and one line per entry; provenance tags are rendered
//! from [`super::PackRef`]. Two packs built from the same facts render
//! identically.

use super::ContextPack;

/// The header every rendered pack carries.
pub const PACK_HEADER: &str =
    "Runtime context pack (rebuilt deterministically each step; runtime facts outrank stale recollection):";

/// Render the pack. Empty packs render as the header only.
pub fn render_pack(pack: &ContextPack) -> String {
    let mut rendered = String::from(PACK_HEADER);
    for section in pack.sections() {
        rendered.push_str("\n\n## ");
        rendered.push_str(section.kind.title());
        for entry in &section.entries {
            rendered.push_str("\n- ");
            rendered.push_str(&entry.text);
            if let Some(reference) = &entry.reference {
                rendered.push(' ');
                rendered.push_str(&reference.tag());
            }
        }
    }
    rendered
}
