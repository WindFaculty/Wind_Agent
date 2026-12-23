//! What a method is, and the registry the generators read.

use schemars::{JsonSchema, SchemaGenerator};
use serde::Serialize;
use serde::de::DeserializeOwned;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MethodKind {
    /// Changes nothing; safe to retry and to share between callers.
    Query,
    /// Changes state; the envelope carries a `request_id`.
    Command,
    /// Starts long work and returns [`JobAccepted`](crate::value::JobAccepted) at once.
    Job,
}

/// Order in which groups are connected to the real backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Group {
    A,
    B,
    C,
    D,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MethodSpec {
    pub name: &'static str,
    pub kind: MethodKind,
    pub group: Group,
    pub timeout_ms: u32,
    pub doc: &'static str,
    /// Protocol v3 methods this one stands in for.
    pub replaces: &'static [&'static str],
}

/// A method with its types. Implemented by [`methods!`](crate::methods).
pub trait Method {
    type Params: Serialize + DeserializeOwned + JsonSchema + Send + 'static;
    type Result: Serialize + DeserializeOwned + JsonSchema + Send + 'static;
    /// Payload of `Job.result` for a `job` method; [`Empty`](crate::value::Empty)
    /// for every other kind.
    type JobResult: Serialize + DeserializeOwned + JsonSchema + Send + 'static;
    const SPEC: MethodSpec;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TopicSpec {
    pub name: &'static str,
    /// `session:<id>` is keyed, `approval` is not.
    pub keyed: bool,
    pub doc: &'static str,
}

/// An event stream with its payload. Implemented by [`topics!`](crate::topics).
pub trait TopicFamily {
    type Event: Serialize + DeserializeOwned + JsonSchema + Send + 'static;
    const SPEC: TopicSpec;
}

#[derive(Debug, Clone, Serialize)]
pub struct MethodEntry {
    #[serde(flatten)]
    pub spec: MethodSpec,
    pub params: String,
    pub result: String,
    /// Type of `Job.result`; only on `job` methods.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_result: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopicEntry {
    #[serde(flatten)]
    pub spec: TopicSpec,
    pub event: String,
}

/// Every method and topic, with their types collected in one schema generator.
pub struct Registry {
    pub schemas: SchemaGenerator,
    pub methods: Vec<MethodEntry>,
    pub topics: Vec<TopicEntry>,
}

impl Registry {
    #[must_use]
    pub fn new(schemas: SchemaGenerator) -> Self {
        Self {
            schemas,
            methods: Vec::new(),
            topics: Vec::new(),
        }
    }

    /// The schema of every type of the contract, by name.
    pub fn definitions(&mut self) -> serde_json::Map<String, serde_json::Value> {
        let mut definitions = self.schemas.take_definitions(true);
        definitions.remove("SafeU64");
        definitions
    }

    pub fn method<M: Method>(&mut self) {
        let params = self.name::<M::Params>();
        let result = self.name::<M::Result>();
        let job_result = if M::SPEC.kind == MethodKind::Job {
            Some(self.name::<M::JobResult>())
        } else {
            None
        };
        self.methods.push(MethodEntry {
            spec: M::SPEC,
            params,
            result,
            job_result,
        });
    }

    pub fn topic<T: TopicFamily>(&mut self) {
        let event = self.name::<T::Event>();
        self.topics.push(TopicEntry {
            spec: T::SPEC,
            event,
        });
    }

    fn name<T: JsonSchema>(&mut self) -> String {
        let _ = self.schemas.subschema_for::<T>();
        T::schema_name().into_owned()
    }
}

/// Declares the methods of one namespace and its `register` function.
///
/// ```ignore
/// methods! {
///     group A;
///     /// Lists sessions, newest first.
///     query "session.list" SessionList(SessionListParams) -> SessionListResult, v3 ["session/list"];
///     /// Pulls a local model; `Job.result` is the `ModelRefreshResult`.
///     job "model.refresh" ModelRefresh(ModelRefreshParams) -> JobAccepted => ModelRefreshResult, v3 ["models/refresh"];
///     /// Slow command with its own time limit.
///     command "git.push" GitPush(GitPushParams) -> GitPushResult, v3 ["git/push"], timeout_ms 300_000;
/// }
/// ```
///
/// Every `job` declares the type of its `Job.result` after `=>`; use
/// `Empty` when it has none.
#[macro_export]
macro_rules! methods {
    (
        group $group:ident;
        $(
            $(#[doc = $doc:literal])+
            $kind:ident $name:literal $type:ident($params:ty) -> $result:ty $(=> $job_result:ty)?,
            v3 [$($v3:literal),*] $(, timeout_ms $timeout:literal)?;
        )+
    ) => {
        $(
            $(#[doc = $doc])+
            #[derive(Debug, Clone, Copy)]
            pub struct $type;

            impl $crate::method::Method for $type {
                type Params = $params;
                type Result = $result;
                type JobResult = $crate::methods!(@job_result $kind $(=> $job_result)?);
                const SPEC: $crate::method::MethodSpec = $crate::method::MethodSpec {
                    name: $name,
                    kind: $crate::methods!(@kind $kind),
                    group: $crate::method::Group::$group,
                    timeout_ms: $crate::methods!(@timeout $kind $($timeout)?),
                    doc: concat!($($doc),+),
                    replaces: &[$($v3),*],
                };
            }
        )+

        pub(crate) fn register_methods(registry: &mut $crate::method::Registry) {
            $(registry.method::<$type>();)+
        }
    };
    (@job_result job => $job_result:ty) => { $job_result };
    (@job_result job) => { compile_error!("a job method declares its Job.result type after `=>`; use `Empty` when it has none") };
    (@job_result $other:ident => $job_result:ty) => { compile_error!("only job methods declare a Job.result type after `=>`") };
    (@job_result $other:ident) => { $crate::value::Empty };
    (@kind query) => { $crate::method::MethodKind::Query };
    (@kind command) => { $crate::method::MethodKind::Command };
    (@kind job) => { $crate::method::MethodKind::Job };
    (@timeout $kind:ident $timeout:literal) => { $timeout };
    (@timeout query) => { 30_000 };
    (@timeout command) => { 60_000 };
    (@timeout job) => { 30_000 };
}

/// Declares the topics of one namespace.
///
/// ```ignore
/// topics! {
///     /// Turns and items of one session.
///     keyed "session" SessionTopic => SessionEvent;
///     /// Approval requests from every source.
///     single "approval" ApprovalTopic => ApprovalEvent;
/// }
/// ```
#[macro_export]
macro_rules! topics {
    ($($(#[doc = $doc:literal])+ $scope:ident $name:literal $type:ident => $event:ty;)+) => {
        $(
            $(#[doc = $doc])+
            #[derive(Debug, Clone, Copy)]
            pub struct $type;

            impl $crate::method::TopicFamily for $type {
                type Event = $event;
                const SPEC: $crate::method::TopicSpec = $crate::method::TopicSpec {
                    name: $name,
                    keyed: $crate::topics!(@keyed $scope),
                    doc: concat!($($doc),+),
                };
            }
        )+

        pub(crate) fn register_topics(registry: &mut $crate::method::Registry) {
            $(registry.topic::<$type>();)+
        }
    };
    (@keyed keyed) => { true };
    (@keyed single) => { false };
}
