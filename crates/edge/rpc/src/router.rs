//! Maps method names to typed handlers.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::method::{Method, MethodSpec};

pub type Reply = Result<Value, ApiError>;
/// A call that runs once it is polled.
pub type Call = Pin<Box<dyn Future<Output = Reply> + Send>>;
type BoxedHandler<C> = Arc<dyn Fn(Arc<C>, Value) -> Call + Send + Sync>;

pub(crate) struct Entry<C> {
    pub spec: MethodSpec,
    pub handler: BoxedHandler<C>,
}

/// Handlers of a host whose shared state is `C`.
pub struct Router<C> {
    entries: HashMap<&'static str, Entry<C>>,
}

impl<C: Send + Sync + 'static> Default for Router<C> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

impl<C: Send + Sync + 'static> Router<C> {
    /// Connects a method. Only connected methods are announced to clients.
    ///
    /// # Panics
    ///
    /// Panics when the method already has a handler.
    pub fn handle<M, F, R>(&mut self, handler: F)
    where
        M: Method,
        F: Fn(Arc<C>, M::Params) -> R + Send + Sync + 'static,
        R: Future<Output = Result<M::Result, ApiError>> + Send + 'static,
    {
        let boxed: BoxedHandler<C> = Arc::new(move |context, params| {
            let params = match serde_json::from_value::<M::Params>(params) {
                Ok(params) => params,
                Err(error) => {
                    let error = invalid_params(M::SPEC.name, &error);
                    return Box::pin(std::future::ready(Err(error)));
                }
            };
            let result = handler(context, params);
            Box::pin(async move {
                let result = result.await?;
                Ok(serde_json::to_value(result).expect("contract types always encode"))
            })
        });
        let previous = self.entries.insert(
            M::SPEC.name,
            Entry {
                spec: M::SPEC,
                handler: boxed,
            },
        );
        assert!(previous.is_none(), "{} has two handlers", M::SPEC.name);
    }

    /// Runs every call connected so far inside `around`, which gets the name of
    /// its method.
    pub fn wrap(&mut self, around: fn(&'static str, Call) -> Call) {
        for (name, entry) in &mut self.entries {
            let (name, inner) = (*name, Arc::clone(&entry.handler));
            entry.handler = Arc::new(move |context, params| around(name, inner(context, params)));
        }
    }

    pub(crate) fn get(&self, method: &str) -> Option<&Entry<C>> {
        self.entries.get(method)
    }

    /// Names of the connected methods, sorted.
    #[must_use]
    pub fn methods(&self) -> Vec<String> {
        let mut names: Vec<_> = self.entries.keys().map(|name| (*name).to_owned()).collect();
        names.sort();
        names
    }
}

fn invalid_params(method: &str, error: &serde_json::Error) -> ApiError {
    ApiError::new(
        ErrorCode::InvalidParams,
        format!("Tham số của {method} không hợp lệ: {error}"),
    )
}
