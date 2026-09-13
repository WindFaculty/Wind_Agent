//! Registry semantics: deterministic JSON-schema validation of canonical
//! arguments. Descriptor lookup and executor wiring live in the adapter until
//! the port inversion (P10/P12); this module owns the rules, not the storage.

pub mod schema;
pub mod validate;

pub use validate::{canonicalize_arguments, validate_arguments};
