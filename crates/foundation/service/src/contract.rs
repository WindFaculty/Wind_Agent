//! The [`service!`](crate::service) macro and what its output is built from.

use std::sync::Arc;

use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::fault::{CallError, Failure};

/// Carries the calls of a generated client.
pub trait Caller: Send + Sync {
    /// Dropping the future cancels the call on the other side.
    fn call(
        self: Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, Failure>>;

    /// Dropping the stream stops it on the other side.
    fn open(
        self: Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> BoxStream<'static, Result<Value, Failure>>;

    /// One way. Posts arrive in order and before any later call; one sent while
    /// the other side is gone is lost.
    fn post(&self, method: &'static str, params: Value);
}

/// Answers calls. [`service!`](crate::service) makes one from an implementation
/// of the trait.
pub trait Handler: Send + Sync {
    /// `None` when the method is not known here.
    fn call(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<BoxFuture<'static, Result<Value, Failure>>>;

    fn open(
        &self,
        _method: &str,
        _params: &Value,
    ) -> Option<BoxStream<'static, Result<Value, Failure>>> {
        None
    }

    /// Must not block: it runs between two messages.
    fn post(&self, _method: &str, _params: &Value) -> bool {
        false
    }

    /// Whether there is work that no call waits for. A busy service is not
    /// stopped for being idle.
    fn busy(&self) -> bool {
        false
    }
}

/// Several contracts on one connection.
pub struct Handlers(pub Vec<Arc<dyn Handler>>);

impl Handler for Handlers {
    fn call(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<BoxFuture<'static, Result<Value, Failure>>> {
        self.0.iter().find_map(|one| one.call(method, params))
    }

    fn open(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<BoxStream<'static, Result<Value, Failure>>> {
        self.0.iter().find_map(|one| one.open(method, params))
    }

    fn post(&self, method: &str, params: &Value) -> bool {
        self.0.iter().any(|one| one.post(method, params))
    }

    fn busy(&self) -> bool {
        self.0.iter().any(|one| one.busy())
    }
}

/// Declares the trait of a service, its client and its handler.
///
/// ```
/// use windagent_service::service;
///
/// service! {
///     /// Adds numbers.
///     pub trait Adder, client AdderClient, handler AdderHandler {
///         calls {
///             fn add(&self, a: u32, b: u32) -> Result<u32, String>;
///         }
///         streams {
///             fn count(&self, to: u32) -> Result<u32, String>;
///         }
///         posts {
///             fn forget(&self);
///         }
///     }
/// }
/// ```
///
/// A call returns a future and a stream method returns a stream of its result
/// type; a post returns nothing and is not answered. Arguments and results are
/// owned and go through serde, and the error type implements
/// `From<`[`CallError`]`>`.
#[macro_export]
macro_rules! service {
    (
        $(#[$meta:meta])*
        $vis:vis trait $Trait:ident, client $Client:ident, handler $Handler:ident {
            $(calls { $(
                $(#[$call_meta:meta])*
                fn $call:ident(&self $(, $call_arg:ident: $call_ty:ty)* $(,)?)
                    -> Result<$call_ok:ty, $call_err:ty>;
            )* })?
            $(streams { $(
                $(#[$stream_meta:meta])*
                fn $stream:ident(&self $(, $stream_arg:ident: $stream_ty:ty)* $(,)?)
                    -> Result<$stream_ok:ty, $stream_err:ty>;
            )* })?
            $(posts { $(
                $(#[$post_meta:meta])*
                fn $post:ident(&self $(, $post_arg:ident: $post_ty:ty)* $(,)?);
            )* })?
        }
    ) => {
        $(#[$meta])*
        $vis trait $Trait: Send + Sync {
            $($(
                $(#[$call_meta])*
                fn $call(&self $(, $call_arg: $call_ty)*)
                    -> $crate::__private::BoxFuture<'_, Result<$call_ok, $call_err>>;
            )*)?
            $($(
                $(#[$stream_meta])*
                fn $stream(&self $(, $stream_arg: $stream_ty)*)
                    -> $crate::__private::BoxStream<'static, Result<$stream_ok, $stream_err>>;
            )*)?
            $($(
                $(#[$post_meta])*
                fn $post(&self $(, $post_arg: $post_ty)*);
            )*)?
        }

        #[doc = concat!("Calls [`", stringify!($Trait), "`] on the other side of a connection.")]
        $vis struct $Client(pub ::std::sync::Arc<dyn $crate::Caller>);

        impl $Trait for $Client {
            $($(
                fn $call(&self $(, $call_arg: $call_ty)*)
                    -> $crate::__private::BoxFuture<'_, Result<$call_ok, $call_err>>
                {
                    $crate::__private::call(
                        &self.0,
                        concat!(stringify!($Trait), ".", stringify!($call)),
                        $crate::__private::encode(&($($call_arg,)*)),
                    )
                }
            )*)?
            $($(
                fn $stream(&self $(, $stream_arg: $stream_ty)*)
                    -> $crate::__private::BoxStream<'static, Result<$stream_ok, $stream_err>>
                {
                    $crate::__private::open(
                        &self.0,
                        concat!(stringify!($Trait), ".", stringify!($stream)),
                        $crate::__private::encode(&($($stream_arg,)*)),
                    )
                }
            )*)?
            $($(
                fn $post(&self $(, $post_arg: $post_ty)*) {
                    if let Ok(params) = $crate::__private::encode(&($($post_arg,)*)) {
                        self.0.post(
                            concat!(stringify!($Trait), ".", stringify!($post)),
                            params,
                        );
                    }
                }
            )*)?
        }

        #[doc = concat!("Answers the calls of [`", stringify!($Client), "`].")]
        $vis struct $Handler(pub ::std::sync::Arc<dyn $Trait>);

        #[allow(unused_variables, clippy::unused_unit)]
        impl $crate::Handler for $Handler {
            fn call(
                &self,
                method: &str,
                params: &$crate::__private::Value,
            ) -> Option<$crate::__private::BoxFuture<
                'static,
                Result<$crate::__private::Value, $crate::Failure>,
            >> {
                $($(
                    if method == concat!(stringify!($Trait), ".", stringify!($call)) {
                        let params = $crate::__private::take(params);
                        let service = ::std::sync::Arc::clone(&self.0);
                        return Some(Box::pin(async move {
                            let ($($call_arg,)*): ($($call_ty,)*) = params?;
                            $crate::__private::reply(service.$call($($call_arg),*).await)
                        }));
                    }
                )*)?
                None
            }

            fn open(
                &self,
                method: &str,
                params: &$crate::__private::Value,
            ) -> Option<$crate::__private::BoxStream<
                'static,
                Result<$crate::__private::Value, $crate::Failure>,
            >> {
                $($(
                    if method == concat!(stringify!($Trait), ".", stringify!($stream)) {
                        let params = $crate::__private::take(params);
                        return Some($crate::__private::rows(params.map(
                            |($($stream_arg,)*): ($($stream_ty,)*)| {
                                self.0.$stream($($stream_arg),*)
                            },
                        )));
                    }
                )*)?
                None
            }

            fn post(&self, method: &str, params: &$crate::__private::Value) -> bool {
                $($(
                    if method == concat!(stringify!($Trait), ".", stringify!($post)) {
                        let params = $crate::__private::take(params);
                        if let Ok(($($post_arg,)*)) = params {
                            let ($($post_arg,)*): ($($post_ty,)*) = ($($post_arg,)*);
                            self.0.$post($($post_arg),*);
                        }
                        return true;
                    }
                )*)?
                false
            }
        }
    };
}

fn broken(error: &serde_json::Error) -> CallError {
    CallError::Broken(error.to_string())
}

pub fn encode(params: &impl Serialize) -> Result<Value, CallError> {
    serde_json::to_value(params).map_err(|error| broken(&error))
}

pub fn take<T: DeserializeOwned>(params: &Value) -> Result<T, Failure> {
    T::deserialize(params).map_err(|error| Failure::Call(broken(&error)))
}

pub fn reply<T: Serialize, E: Serialize>(result: Result<T, E>) -> Result<Value, Failure> {
    match result {
        Ok(value) => encode(&value).map_err(Failure::Call),
        Err(error) => Err(match encode(&error) {
            Ok(error) => Failure::Answer(error),
            Err(error) => Failure::Call(error),
        }),
    }
}

pub fn rows<T: Serialize + 'static, E: Serialize + 'static>(
    stream: Result<BoxStream<'static, Result<T, E>>, Failure>,
) -> BoxStream<'static, Result<Value, Failure>> {
    match stream {
        Ok(stream) => stream.map(reply).boxed(),
        Err(failure) => futures_util::stream::iter([Err(failure)]).boxed(),
    }
}

fn result<T, E>(outcome: Result<Value, Failure>) -> Result<T, E>
where
    T: DeserializeOwned,
    E: DeserializeOwned + From<CallError>,
{
    match outcome {
        Ok(value) => T::deserialize(value).map_err(|error| broken(&error).into()),
        Err(Failure::Answer(error)) => {
            Err(E::deserialize(error).unwrap_or_else(|error| broken(&error).into()))
        }
        Err(Failure::Call(error)) => Err(error.into()),
    }
}

pub fn call<T, E>(
    caller: &Arc<dyn Caller>,
    method: &'static str,
    params: Result<Value, CallError>,
) -> BoxFuture<'static, Result<T, E>>
where
    T: DeserializeOwned,
    E: DeserializeOwned + From<CallError>,
{
    let caller = Arc::clone(caller);
    Box::pin(async move { result(caller.call(method, params?).await) })
}

pub fn open<T, E>(
    caller: &Arc<dyn Caller>,
    method: &'static str,
    params: Result<Value, CallError>,
) -> BoxStream<'static, Result<T, E>>
where
    T: DeserializeOwned + Send + 'static,
    E: DeserializeOwned + From<CallError> + Send + 'static,
{
    match params {
        Ok(params) => Arc::clone(caller).open(method, params).map(result).boxed(),
        Err(error) => futures_util::stream::iter([Err(error.into())]).boxed(),
    }
}
