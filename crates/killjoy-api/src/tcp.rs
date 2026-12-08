//! The loopback transport: the same `/v1` API on `127.0.0.1`, for browsers
//! and other clients that can't open a Unix socket, plus the dashboard's
//! built files. See "Loopback TCP" in `docs/local-api.md`.
//!
//! A browser on this machine can be made to send requests to any loopback
//! port by any site it visits, so every request is checked before it reaches
//! the API:
//!
//! - the `Host` header must name this server (`127.0.0.1:<port>` or
//!   `localhost:<port>`), which defeats DNS rebinding;
//! - an `Origin` header, when present, must be this server's own origin;
//! - API requests need `Authorization: Bearer <token>`, compared in constant
//!   time, and a browser's `Sec-Fetch-Site`, when sent, must be
//!   `same-origin` or `none`.
//!
//! No CORS headers are ever sent, so other origins can't read responses or
//! send the `Authorization` header. The dashboard's own files are public (they
//! are the same in every build) and are served without the token.

use std::future::Future;
use std::io::{self, Write as _};
use std::net::{Ipv4Addr, SocketAddr};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use tokio::sync::watch;

use crate::{ApiError, Backend, CompleteAccountLink, PREFIX};

/// One of the dashboard's built files.
#[derive(Debug, Clone, Copy)]
pub struct Asset {
    /// The URL path, such as `/index.html` or `/assets/index-1a2b3c.js`.
    pub path: &'static str,
    pub body: &'static [u8],
    pub content_type: &'static str,
}

/// The dashboard's files as built into this binary from `web/build` by the
/// build script. Empty when the dashboard wasn't built first; the server
/// then shows a page saying how to build it.
pub static DASHBOARD: &[Asset] = include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));

/// The content security policy for every response: nothing from any other
/// origin, no inline scripts, no frames.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
    style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; \
    manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// The bearer token API requests over loopback must carry. Its `Debug`
/// doesn't show the value.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(…)")
    }
}

impl Token {
    /// 32 random bytes as 64 lowercase hex characters.
    pub fn generate() -> io::Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Self(bytes.iter().map(|b| format!("{b:02x}")).collect()))
    }

    /// A token with this value, for tests and for callers that store the
    /// token themselves. It must be at least 32 characters of letters,
    /// digits, `-` and `_`.
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        let valid = value.len() >= 32
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        valid.then_some(Self(value))
    }

    /// Reads the token at `path`, or creates a new one there (mode 600, in a
    /// directory created with mode 700). A file that is malformed or that
    /// other users could read is replaced, since its token may have leaked.
    ///
    /// On Windows there are no modes to set or check: the file takes the
    /// access list of its directory, which under the user's profile lets in
    /// that user, the system and administrators only.
    pub fn load_or_create(path: &Path) -> io::Result<Self> {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.is_file() && is_private(&meta) {
                if let Some(token) = Self::new(std::fs::read_to_string(path)?.trim()) {
                    return Ok(token);
                }
            }
        }
        let token = Self::generate()?;
        write_private(path, &token.0)?;
        Ok(token)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Compares in time that depends only on the lengths, which aren't secret.
    fn matches(&self, candidate: &[u8]) -> bool {
        let expected = self.0.as_bytes();
        if expected.len() != candidate.len() {
            return false;
        }
        let difference = expected
            .iter()
            .zip(candidate)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        std::hint::black_box(difference) == 0
    }
}

/// Whether nobody but the file's owner can read it.
#[cfg(unix)]
fn is_private(meta: &std::fs::Metadata) -> bool {
    meta.permissions().mode() & 0o077 == 0
}

#[cfg(not(unix))]
fn is_private(_meta: &std::fs::Metadata) -> bool {
    true
}

/// Writes `contents` to `path` with mode 600, replacing it atomically. The
/// directory is created with mode 700 if it is missing.
fn write_private(path: &Path, contents: &str) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(dir)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".new");
    let temporary = PathBuf::from(temporary);
    let _ = std::fs::remove_file(&temporary);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)
}

/// How [`serve_tcp`] runs.
#[derive(Debug, Clone)]
pub struct LoopbackOptions {
    /// The token API requests must carry.
    pub token: Token,
    /// Where to write the bound address (see [`crate::loopback::address_path`])
    /// so `killjoy open` can find the server. Removed on a clean shutdown.
    pub address_file: Option<PathBuf>,
    /// The dashboard's files. [`DASHBOARD`] unless a test swaps them.
    pub assets: &'static [Asset],
}

impl LoopbackOptions {
    pub fn new(token: Token) -> Self {
        Self {
            token,
            address_file: None,
            assets: DASHBOARD,
        }
    }

    pub fn address_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.address_file = Some(path.into());
        self
    }
}

/// A bound loopback TCP server ready to serve the API and dashboard.
///
/// Binding separately from serving lets a daemon check whether the port is
/// available (and write `options.address_file`) before accepting requests.
pub struct LoopbackServer {
    listener: tokio::net::TcpListener,
    bound: SocketAddr,
    options: LoopbackOptions,
}

impl LoopbackServer {
    /// Binds `addr` (which must be on `127.0.0.1`) and writes
    /// `options.address_file` if configured. Port 0 picks a free port.
    pub async fn bind(addr: SocketAddr, options: LoopbackOptions) -> io::Result<Self> {
        if addr.ip() != Ipv4Addr::LOCALHOST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the loopback server binds only 127.0.0.1, not {}",
                    addr.ip()
                ),
            ));
        }
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let bound = listener.local_addr()?;
        if let Some(path) = &options.address_file {
            write_private(path, &bound.to_string())?;
        }
        Ok(Self {
            listener,
            bound,
            options,
        })
    }

    /// The bound address (useful when port 0 was requested).
    pub fn local_addr(&self) -> SocketAddr {
        self.bound
    }

    /// Serves the API and the dashboard until `shutdown` completes, then
    /// removes `options.address_file` if it was set.
    pub async fn serve(
        self,
        backend: Arc<dyn Backend>,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> io::Result<()> {
        let address_file = self.options.address_file.clone();
        let (sender, receiver) = watch::channel(false);
        let sender = Arc::new(sender);
        let app = loopback_router_with_shutdown(
            backend,
            self.options,
            self.bound.port(),
            sender.clone(),
            receiver,
        );
        let result = axum::serve(self.listener, app)
            .with_graceful_shutdown(async move {
                shutdown.await;
                sender.send_replace(true);
            })
            .await;
        if let Some(path) = address_file {
            let _ = std::fs::remove_file(path);
        }
        result
    }
}

/// Serves the API and the dashboard on `addr` until `shutdown` completes.
///
/// `addr` must be on `127.0.0.1`; anything else is refused with
/// `InvalidInput`. Port 0 picks a free port; the bound address is written to
/// `options.address_file` once listening.
pub async fn serve_tcp(
    addr: SocketAddr,
    backend: Arc<dyn Backend>,
    options: LoopbackOptions,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    LoopbackServer::bind(addr, options)
        .await?
        .serve(backend, shutdown)
        .await
}

/// The loopback router for a server listening on `port`, without a shutdown
/// signal. For tests and for callers that run their own listener.
pub fn loopback_router(backend: Arc<dyn Backend>, options: LoopbackOptions, port: u16) -> Router {
    let (sender, receiver) = watch::channel(false);
    loopback_router_with_shutdown(backend, options, port, Arc::new(sender), receiver)
}

#[derive(Clone)]
struct Guard {
    token: Token,
    hosts: Arc<[String; 2]>,
    origins: Arc<[String; 2]>,
}

fn loopback_router_with_shutdown(
    backend: Arc<dyn Backend>,
    options: LoopbackOptions,
    port: u16,
    sender: Arc<watch::Sender<bool>>,
    shutdown: watch::Receiver<bool>,
) -> Router {
    let guard = Guard {
        token: options.token,
        hosts: Arc::new([format!("127.0.0.1:{port}"), format!("localhost:{port}")]),
        origins: Arc::new([
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ]),
    };
    let assets = options.assets;
    let return_backend = backend.clone();
    crate::server::router_with_shutdown(backend, sender, shutdown)
        .route(
            "/account/return",
            get(move |query: Query<AccountReturnQuery>| {
                let backend = return_backend.clone();
                async move { account_return_page(backend, query.0).await }
            }),
        )
        .fallback(move |method: Method, request: Request| static_file(assets, method, request))
        .layer(middleware::from_fn_with_state(guard, check))
}

#[derive(Deserialize)]
struct AccountReturnQuery {
    #[serde(default)]
    link: String,
    #[serde(default)]
    code: String,
}

const ACCOUNT_RETURN_OK_HTML: &str = "<!doctype html><html lang=en><meta charset=utf-8>\
<title>Signed in — Killjoy</title>\
<body><h1>Signed in</h1><p>You can close this tab and return to Killjoy.</p></body></html>";

const ACCOUNT_RETURN_ERR_HTML: &str = "<!doctype html><html lang=en><meta charset=utf-8>\
<title>Sign-in expired — Killjoy</title>\
<body><h1>Sign-in expired</h1><p>This sign-in request is no longer active. Start again from Killjoy.</p></body></html>";

/// Handles the browser redirect back from `accounts.killjoy.day` after
/// approving a same-device sign-in from the desktop dashboard. Never echoes
/// `code` into the response body.
async fn account_return_page(backend: Arc<dyn Backend>, query: AccountReturnQuery) -> Response {
    let ok = !query.link.trim().is_empty()
        && !query.code.trim().is_empty()
        && backend
            .complete_account_link(CompleteAccountLink {
                id: query.link,
                code: query.code,
            })
            .await
            .is_ok();
    let (status, html) = if ok {
        (StatusCode::OK, ACCOUNT_RETURN_OK_HTML)
    } else {
        (StatusCode::BAD_REQUEST, ACCOUNT_RETURN_ERR_HTML)
    };
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        html,
    )
        .into_response()
}

fn refuse(status: StatusCode, message: &str) -> Response {
    let mut response = ApiError::forbidden(message).into_response();
    *response.status_mut() = status;
    response
}

/// Checks `Host`, `Origin` and, for the API, the token and `Sec-Fetch-Site`,
/// then adds the security headers to whatever is returned.
async fn check(State(guard): State<Guard>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let text = |name: HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    let host_ok = text(header::HOST).is_some_and(|host| guard.hosts.iter().any(|h| h == host));
    let origin_ok = headers.get(header::ORIGIN).is_none_or(|o| {
        o.to_str()
            .is_ok_and(|o| guard.origins.iter().any(|g| g == o))
    });
    let is_api =
        request.uri().path() == PREFIX || request.uri().path().starts_with(&format!("{PREFIX}/"));
    let mut response = if !host_ok {
        refuse(
            StatusCode::FORBIDDEN,
            "this server answers only to 127.0.0.1 and localhost",
        )
    } else if !origin_ok {
        refuse(
            StatusCode::FORBIDDEN,
            "requests from other origins are refused",
        )
    } else if is_api && !site_ok(headers) {
        refuse(
            StatusCode::FORBIDDEN,
            "requests from other sites are refused",
        )
    } else if is_api && !bearer(headers).is_some_and(|t| guard.token.matches(t)) {
        refuse(
            StatusCode::UNAUTHORIZED,
            "missing or wrong token: open the dashboard with `killjoy open`",
        )
    } else {
        next.run(request).await
    };
    let set = response.headers_mut();
    let fixed = |value: &'static str| HeaderValue::from_static(value);
    set.insert(
        header::CONTENT_SECURITY_POLICY,
        fixed(CONTENT_SECURITY_POLICY),
    );
    set.insert(header::X_CONTENT_TYPE_OPTIONS, fixed("nosniff"));
    set.insert(header::REFERRER_POLICY, fixed("no-referrer"));
    set.insert(header::X_FRAME_OPTIONS, fixed("DENY"));
    set.insert(
        HeaderName::from_static("cross-origin-resource-policy"),
        fixed("same-origin"),
    );
    set.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        fixed("same-origin"),
    );
    if is_api {
        set.insert(header::CACHE_CONTROL, fixed("no-store"));
    }
    response
}

fn site_ok(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-site")
        .is_none_or(|v| matches!(v.as_bytes(), b"same-origin" | b"none"))
}

fn bearer(headers: &HeaderMap) -> Option<&[u8]> {
    let value = headers.get(header::AUTHORIZATION)?.as_bytes();
    let scheme = value.get(..7)?;
    scheme
        .eq_ignore_ascii_case(b"bearer ")
        .then(|| value[7..].trim_ascii())
}

const NOT_BUILT: &str = "<!doctype html><meta charset=utf-8><title>Killjoy</title>\
<p>The dashboard wasn't built into this copy of the service.</p>\
<p>Run <code>pnpm install &amp;&amp; pnpm build</code> in <code>web/</code>, then build the service again.</p>";

async fn static_file(assets: &'static [Asset], method: Method, request: Request) -> Response {
    let path = request.uri().path();
    if path == PREFIX || path.starts_with(&format!("{PREFIX}/")) {
        return ApiError::not_found("no such endpoint").into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return refuse(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    let wanted = if path == "/" { "/index.html" } else { path };
    let Some(asset) = assets.iter().find(|a| a.path == wanted) else {
        if assets.is_empty() && wanted == "/index.html" {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-cache"),
                ],
                NOT_BUILT,
            )
                .into_response();
        }
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "not found",
        )
            .into_response();
    };
    // Vite names everything under /assets/ by its content hash.
    let cache = if asset.path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(asset.body)
    };
    (
        [
            (header::CONTENT_TYPE, asset.content_type),
            (header::CACHE_CONTROL, cache),
        ],
        body,
    )
        .into_response()
}
