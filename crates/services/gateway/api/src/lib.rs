//! Model providers: catalog, routing, limits, budgets and usage.
//!
//! [`ModelService`] is what other parts of the app ask of the gateway;
//! [`ModelGateway`] is the same call contract for the agent loop, which is
//! generic over it. The rest is settings and what the gateway reports.

mod budgets;
mod call;
mod common;
mod credentials;
mod decision;
mod error;
mod event;
mod failure;
mod models;
mod notification;
mod quota;
mod routing;
mod safety;
mod search;
mod service;
mod settings;
mod usage;

pub use budgets::*;
pub use call::*;
pub use common::*;
pub use credentials::*;
pub use decision::*;
pub use error::*;
pub use event::*;
pub use failure::*;
pub use models::*;
pub use notification::*;
pub use quota::*;
pub use routing::*;
pub use safety::*;
pub use search::*;
pub use service::*;
pub use settings::*;
pub use usage::*;

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
