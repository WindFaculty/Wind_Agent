//! Code intelligence service: workspace code graph indexes and language
//! servers. Depends only on `services/code/*` and `foundation/*`; every host
//! need crosses the narrow traits in [`host`].

pub mod codegraph;
pub mod host;
pub mod lsp;
pub mod remote;
pub mod service;
pub mod session_graph;
