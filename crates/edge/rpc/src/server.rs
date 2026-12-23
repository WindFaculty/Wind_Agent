//! Connections, and what outlives them.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::frame::{API_VERSION, Request, Response};
use windagent_api_v4::method::{Method, MethodKind};
use windagent_api_v4::ns::event::{
    EventSubscribe, EventSubscribeParams, EventSubscribeResult, EventUnsubscribe,
    EventUnsubscribeParams, TopicSubscribed,
};
use windagent_api_v4::ns::system::{
    HandshakeParams, HandshakeResult, ServiceStatus, SystemHandshake,
};
use windagent_api_v4::value::{Empty, RequestId, SafeU64};

use crate::router::{Reply, Router};
use crate::{EventHub, frame};

/// Large enough for a message with a few inline images.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Finished commands whose result is kept for a client that sends them again.
const MAX_REMEMBERED: usize = 1024;
/// Messages waiting for a slow client before its requests have to wait too.
const OUTBOX: usize = 256;
const EVENTS_PER_TURN: usize = 64;

/// What `system.handshake` says about the host.
pub struct HostDescription {
    pub build_id: String,
    pub host_version: String,
    pub services: Vec<ServiceStatus>,
}

type Describe = Box<dyn Fn() -> HostDescription + Send + Sync>;

pub struct Server<C> {
    context: Arc<C>,
    router: Router<C>,
    hub: Arc<EventHub>,
    describe: Describe,
    /// Name, and whether it needs an id.
    topics: HashMap<&'static str, bool>,
    commands: Mutex<Commands>,
}

#[derive(Default)]
struct Commands {
    known: HashMap<RequestId, Command>,
    order: VecDeque<RequestId>,
}

#[derive(Clone)]
struct Command {
    method: String,
    params: Value,
    outcome: watch::Receiver<Option<Reply>>,
}

impl<C: Send + Sync + 'static> Server<C> {
    pub fn new(
        context: Arc<C>,
        router: Router<C>,
        hub: Arc<EventHub>,
        describe: impl Fn() -> HostDescription + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            context,
            router,
            hub,
            describe: Box::new(describe),
            topics: windagent_api_v4::registry()
                .topics
                .iter()
                .map(|topic| (topic.spec.name, topic.spec.keyed))
                .collect(),
            commands: Mutex::new(Commands::default()),
        })
    }

    /// Serves a stream of length-prefixed frames until it ends. `first` is a
    /// frame that the caller already read to find out which version is spoken.
    pub async fn serve<R, W>(
        self: &Arc<Self>,
        first: Option<Vec<u8>>,
        mut input: R,
        mut output: W,
    ) -> io::Result<()>
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send,
    {
        let (incoming, received) = mpsc::channel(OUTBOX);
        let (outgoing, mut replies) = mpsc::channel::<Arc<Vec<u8>>>(OUTBOX);
        if let Some(first) = first {
            let _ = incoming.send(first).await;
        }
        let read = async move {
            while let Some(body) = frame::read(&mut input, MAX_FRAME_BYTES).await? {
                if incoming.send(body).await.is_err() {
                    break;
                }
            }
            Ok(())
        };
        let write = async move {
            while let Some(body) = replies.recv().await {
                frame::write(&mut output, &body).await?;
            }
            io::Result::Ok(())
        };
        // The writer ends after the connection dropped its sender, so every
        // reply that is already queued still goes out.
        let (read, (), write) = tokio::join!(read, self.connect(received, outgoing), write);
        read.and(write)
    }

    /// Serves one connection given as whole messages, whatever carries them.
    pub async fn connect(
        self: &Arc<Self>,
        mut incoming: mpsc::Receiver<Vec<u8>>,
        outgoing: mpsc::Sender<Arc<Vec<u8>>>,
    ) {
        let mut changes = self.hub.changes();
        let mut topics = BTreeMap::<String, u64>::new();
        let mut calls = JoinSet::new();
        let mut greeted = false;
        loop {
            tokio::select! {
                message = incoming.recv() => {
                    let Some(message) = message else { break };
                    let Ok(request) = serde_json::from_slice::<Request>(&message) else {
                        // Without an id there is nobody to answer.
                        continue;
                    };
                    let id = request.id;
                    match self.inline(&request, &mut greeted, &mut topics) {
                        Some(reply) => {
                            if send(&outgoing, id, reply).await.is_err() {
                                break;
                            }
                            if request.method == EventSubscribe::SPEC.name {
                                changes.mark_changed();
                            }
                        }
                        None => {
                            let server = Arc::clone(self);
                            let outgoing = outgoing.clone();
                            calls.spawn(async move {
                                let reply = server.call(request).await;
                                let _ = send(&outgoing, id, reply).await;
                            });
                        }
                    }
                }
                Ok(()) = changes.changed() => {
                    // One round at a time, so requests are still read under a flood of events.
                    match self.forward(&outgoing, &mut topics).await {
                        Ok(true) => changes.mark_changed(),
                        Ok(false) => {}
                        Err(Closed) => break,
                    }
                }
                Some(_) = calls.join_next() => {}
            }
        }
        // Queries stop here; commands run in tasks of their own.
        calls.shutdown().await;
    }

    /// Calls that belong to the connection itself, answered in order.
    fn inline(
        &self,
        request: &Request,
        greeted: &mut bool,
        topics: &mut BTreeMap<String, u64>,
    ) -> Option<Reply> {
        if request.method == SystemHandshake::SPEC.name {
            let reply = self.handshake(&request.params);
            *greeted |= reply.is_ok();
            return Some(reply);
        }
        if !*greeted {
            return Some(Err(ApiError::new(
                ErrorCode::InvalidState,
                "Phải gọi system.handshake trước.",
            )));
        }
        if request.method == EventSubscribe::SPEC.name {
            return Some(self.subscribe(&request.params, topics));
        }
        if request.method == EventUnsubscribe::SPEC.name {
            return Some(
                params::<EventUnsubscribeParams>(&request.params).map(|params| {
                    for topic in &params.topics {
                        topics.remove(topic);
                    }
                    encode(&Empty {})
                }),
            );
        }
        None
    }

    fn handshake(&self, value: &Value) -> Reply {
        let params: HandshakeParams = params(value)?;
        if params.api_version != API_VERSION {
            return Err(ApiError::new(
                ErrorCode::VersionMismatch,
                format!(
                    "Host dùng API v{API_VERSION}, giao diện dùng v{}.",
                    params.api_version
                ),
            ));
        }
        let host = (self.describe)();
        let mut methods = self.router.methods();
        methods.extend(
            [
                SystemHandshake::SPEC.name,
                EventSubscribe::SPEC.name,
                EventUnsubscribe::SPEC.name,
            ]
            .map(str::to_owned),
        );
        methods.sort();
        Ok(encode(&HandshakeResult {
            api_version: API_VERSION,
            build_id: host.build_id,
            host_version: host.host_version,
            methods,
            max_frame_bytes: SafeU64::new(MAX_FRAME_BYTES as u64),
            services: host.services,
        }))
    }

    fn has_topic(&self, topic: &str) -> bool {
        match topic.split_once(':') {
            Some((name, key)) => !key.is_empty() && self.topics.get(name) == Some(&true),
            None => self.topics.get(topic) == Some(&false),
        }
    }

    fn subscribe(&self, value: &Value, topics: &mut BTreeMap<String, u64>) -> Reply {
        let params: EventSubscribeParams = params(value)?;
        for request in &params.topics {
            if !self.has_topic(&request.topic) {
                return Err(ApiError::new(
                    ErrorCode::InvalidParams,
                    format!("Không có topic {}.", request.topic),
                ));
            }
        }
        let topics = params
            .topics
            .into_iter()
            .map(|request| {
                let (watermark, resync_required) =
                    self.hub.start(&request.topic, request.since.as_ref());
                topics.insert(request.topic.clone(), watermark.seq.get());
                TopicSubscribed {
                    topic: request.topic,
                    watermark,
                    resync_required,
                }
            })
            .collect();
        Ok(encode(&EventSubscribeResult { topics }))
    }

    /// Sends some of what is new from every topic. `true` when more may follow.
    async fn forward(
        &self,
        outgoing: &mpsc::Sender<Arc<Vec<u8>>>,
        topics: &mut BTreeMap<String, u64>,
    ) -> Result<bool, Closed> {
        let mut more = false;
        for (topic, seq) in topics.iter_mut() {
            let (messages, end) = self.hub.after(topic, *seq, EVENTS_PER_TURN);
            *seq = end;
            more |= messages.len() == EVENTS_PER_TURN;
            for message in messages {
                outgoing.send(message).await.map_err(|_| Closed)?;
            }
        }
        Ok(more)
    }

    async fn call(self: Arc<Self>, request: Request) -> Reply {
        let Some(entry) = self.router.get(&request.method) else {
            return Err(ApiError::new(
                ErrorCode::Unsupported,
                format!("Host này chưa hỗ trợ {}.", request.method),
            ));
        };
        let run = (entry.handler)(Arc::clone(&self.context), request.params.clone());
        if entry.spec.kind == MethodKind::Query {
            return run.await;
        }
        let Some(request_id) = request.request_id else {
            return Err(ApiError::new(
                ErrorCode::InvalidParams,
                format!("{} cần request_id.", request.method),
            ));
        };
        let mut outcome = {
            let mut commands = self.commands.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(known) = commands.known.get(&request_id) {
                if known.method != request.method || known.params != request.params {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParams,
                        "request_id này đã dùng cho một lệnh khác.",
                    ));
                }
                known.outcome.clone()
            } else {
                let (sender, outcome) = watch::channel(None);
                commands.remember(
                    request_id,
                    Command {
                        method: request.method,
                        params: request.params,
                        outcome: outcome.clone(),
                    },
                );
                // Not tied to the connection: a client that comes back gets the result.
                tokio::spawn(async move {
                    let reply = run.await;
                    sender.send_replace(Some(reply));
                });
                outcome
            }
        };
        let reply = outcome.wait_for(Option::is_some).await;
        reply.map_or_else(
            // The sender is dropped unused only when the handler panicked.
            |_| {
                Err(ApiError::new(
                    ErrorCode::Internal,
                    "Lệnh dừng vì lỗi bên trong.",
                ))
            },
            |reply| reply.clone().expect("waited for a value"),
        )
    }
}

impl Commands {
    fn remember(&mut self, id: RequestId, command: Command) {
        while self.order.len() >= MAX_REMEMBERED {
            if let Some(oldest) = self.order.pop_front() {
                self.known.remove(&oldest);
            }
        }
        self.order.push_back(id.clone());
        self.known.insert(id, command);
    }
}

struct Closed;

async fn send(outgoing: &mpsc::Sender<Arc<Vec<u8>>>, id: u64, reply: Reply) -> Result<(), Closed> {
    let encode = |reply| serde_json::to_vec(&Response::new(id, reply));
    let mut body = encode(reply).expect("JSON values always encode");
    if body.len() > MAX_FRAME_BYTES {
        let error = ApiError::new(
            ErrorCode::FrameTooLarge,
            "Kết quả quá lớn để gửi trong một lần.",
        );
        body = encode(Err(error)).expect("JSON values always encode");
    }
    outgoing.send(Arc::new(body)).await.map_err(|_| Closed)
}

fn params<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, ApiError> {
    T::deserialize(value).map_err(|error| {
        ApiError::new(
            ErrorCode::InvalidParams,
            format!("Tham số không hợp lệ: {error}"),
        )
    })
}

fn encode<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("contract types always encode")
}
