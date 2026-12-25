//! Model providers: catalog, routing, limits, budgets and usage.
//!
//! [`ModelService`] is what other parts of the app ask of the gateway;
//! [`ModelGateway`] is the same call contract for the agent loop, which is
//! generic over it. The rest is settings and what the gateway reports.

pub mod auto_config;
mod budgets;
mod call;
mod catalog_view;
mod common;
mod credentials;
mod decision;
mod diagnostics;
mod error;
mod event;
mod failure;
mod key;
mod models;
mod money;
mod notification;
mod pacific_time;
mod provider;
mod quota;
mod routing;
mod safety;
mod search;
mod service;
mod settings;
mod transport;
mod usage;

pub use budgets::*;
pub use call::*;
pub use catalog_view::*;
pub use common::*;
pub use credentials::*;
pub use decision::*;
pub use diagnostics::*;
pub use error::*;
pub use event::*;
pub use failure::*;
pub use key::*;
pub use models::*;
pub use money::*;
pub use notification::*;
pub use pacific_time::*;
pub use provider::*;
pub use quota::*;
pub use routing::*;
pub use safety::*;
pub use search::*;
pub use service::*;
pub use settings::*;
pub use transport::*;
pub use usage::*;

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
