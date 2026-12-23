//! Read-only loopback HTTP server that renders a workspace HTML file in an
//! iframe (`file.preview.open`).
//!
//! Start one [`Preview`] with a [`PreviewSource`], then [`Preview::open`] a file
//! to get a URL holding a random ticket. The ticket is bound to one root, so the
//! page's relative stylesheets, images and scripts load from the same root, and
//! nothing else does. The source decides which files may be read; this crate
//! only refuses paths that could mean something else than they say.
//!
//! The content security policy keeps the page from loading or calling anything
//! but its own ticket. A policy cannot stop a frame from navigating itself away,
//! so the embedding page must restrict `frame-src` to loopback.

mod path;
mod response;
mod ticket;

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use tokio::sync::oneshot;

use crate::ticket::Tickets;

/// Reports what the user selects in the page to the embedding page, with
/// `postMessage`, and highlights the passages it sends back.
pub const SELECTION_SCRIPT: &str = include_str!("selection.js");

pub trait PreviewSource: Send + Sync + 'static {
    /// Reads a file of the root. `relative_path` uses `/` and never leaves the
    /// root by itself. Called on a blocking thread.
    fn read(&self, root_key: &str, relative_path: &str) -> Result<Vec<u8>, PreviewError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewError {
    NotFound,
    Forbidden,
    TooLarge,
}

impl std::fmt::Display for PreviewError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::NotFound => "không tìm thấy tệp",
            Self::Forbidden => "không được đọc tệp này",
            Self::TooLarge => "tệp quá lớn",
        })
    }
}

impl std::error::Error for PreviewError {}

#[derive(Clone, Debug)]
pub struct PreviewOptions {
    /// How long a ticket lives after it was last used.
    pub ticket_ttl: Duration,
    /// Live tickets kept; the one closest to expiry gives way to a new one.
    pub max_tickets: usize,
    /// Script added at the end of every `text/html` page; [`SELECTION_SCRIPT`]
    /// unless replaced or removed.
    pub html_script: Option<String>,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            ticket_ttl: Duration::from_secs(30 * 60),
            max_tickets: 64,
            html_script: Some(SELECTION_SCRIPT.to_owned()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    pub url: String,
    /// Epoch milliseconds; every use of the URL moves it further.
    pub expires_ms: u64,
}

struct State {
    source: Arc<dyn PreviewSource>,
    tickets: Tickets,
    html_script: Option<String>,
    /// `127.0.0.1:<port>`, the only `Host` that is answered.
    authority: String,
}

/// The running server. Dropping it stops it and voids every ticket.
pub struct Preview {
    state: Arc<State>,
    stop: Option<oneshot::Sender<()>>,
}

impl Preview {
    /// Listens on a free loopback port. Needs a running Tokio runtime.
    pub fn start(source: Arc<dyn PreviewSource>, options: PreviewOptions) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        listener.set_nonblocking(true)?;
        let authority = listener.local_addr()?.to_string();
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let state = Arc::new(State {
            source,
            tickets: Tickets::new(options.ticket_ttl, options.max_tickets),
            html_script: options.html_script,
            authority,
        });
        let app = Router::new()
            .fallback(response::serve)
            .with_state(Arc::clone(&state));
        let (stop, stopped) = oneshot::channel::<()>();
        tokio::spawn(async move {
            // Ends only when told to: axum retries failed accepts itself.
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = stopped.await;
                })
                .await;
        });
        Ok(Self {
            state,
            stop: Some(stop),
        })
    }

    /// Makes a URL for `path` under `root_key`. Whether the file exists is found
    /// out when it is fetched.
    pub fn open(&self, root_key: &str, path: &str) -> Result<Opened, PreviewError> {
        if !path::is_safe(path) {
            return Err(PreviewError::Forbidden);
        }
        let (ticket, expires_ms) = self
            .state
            .tickets
            .issue(root_key)
            .ok_or(PreviewError::Forbidden)?;
        let encoded = path::encode(path);
        Ok(Opened {
            url: format!("http://{}/{ticket}/{encoded}", self.state.authority),
            expires_ms,
        })
    }

    /// Voids a ticket, given either itself or a URL that holds it.
    pub fn close(&self, url_or_ticket: &str) {
        let ticket = match url_or_ticket.strip_prefix("http://") {
            Some(rest) => rest.split('/').nth(1).unwrap_or_default(),
            None => url_or_ticket,
        };
        self.state.tickets.revoke(ticket);
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        // Requests already on an open connection find no ticket.
        self.state.tickets.clear();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}
