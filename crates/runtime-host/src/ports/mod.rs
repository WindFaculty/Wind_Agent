//! What each domain asks of the host, answered here and nowhere else.
//!
//! One file per domain. A domain names what it needs in a trait of its own; the
//! file here implements it with the host's layers. Domains never see the host.

pub(crate) mod memory;
