//! HTTP and WebSocket transport boundary for [`crate::RelayClient`] and
//! [`crate::AccountsClient`].
//!
//! Native targets use `reqwest` + `tokio-tungstenite` ([`NativeTransport`]);
//! `wasm32-unknown-unknown` uses browser `fetch` + `WebSocket`
//! ([`BrowserTransport`]).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::SyncError;

/// Boxed `Send` future returned by [`Transport`] methods.
pub type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
}

impl HttpMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
        }
    }
}

impl std::fmt::Display for HttpMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub retry_after: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum WsOutgoing {
    Text(String),
    Pong(Vec<u8>),
    Close,
}

#[derive(Debug, Clone)]
pub enum WsIncoming {
    Text(String),
    Ping(Vec<u8>),
    Pong,
    /// The remote peer closed the WebSocket (with close code when available).
    Closed {
        code: Option<u16>,
        reason: String,
    },
}

/// Live full-duplex WebSocket connection bridged over `tokio::sync::mpsc`.
///
/// Dropping `tx` (or the connection) closes the underlying WebSocket.
pub struct WsConnection {
    pub tx: mpsc::Sender<WsOutgoing>,
    pub rx: mpsc::Receiver<Result<WsIncoming, SyncError>>,
}

/// Transport abstraction for HTTP requests and WebSocket connections.
pub trait Transport: Send + Sync + 'static {
    fn http(&self, req: HttpRequest) -> TransportFuture<'_, Result<HttpResponse, SyncError>>;

    fn connect_ws(
        &self,
        url: String,
        connect_timeout: Duration,
    ) -> TransportFuture<'_, Result<WsConnection, SyncError>>;
}

/// Returns the platform's default [`Transport`] (`NativeTransport` natively,
/// `BrowserTransport` on `wasm32-unknown-unknown`).
pub fn default_transport(
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<Arc<dyn Transport>, SyncError> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(Arc::new(NativeTransport::with_timeouts(
            connect_timeout,
            read_timeout,
        )?))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (connect_timeout, read_timeout);
        Ok(Arc::new(BrowserTransport::new()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::time::Duration;

    use futures_util::{SinkExt, StreamExt};
    use tokio::sync::mpsc;
    use tokio_tungstenite::{connect_async, tungstenite, tungstenite::Message};

    use crate::error::{code_from_status, error_from_http, parse_retry_after};
    use crate::SyncError;

    use super::{
        HttpMethod, HttpRequest, HttpResponse, Transport, TransportFuture, WsConnection,
        WsIncoming, WsOutgoing,
    };

    const WS_CHANNEL_CAPACITY: usize = 64;

    /// Native HTTP/WebSocket transport backed by `reqwest` and `tokio-tungstenite`.
    #[derive(Clone)]
    pub struct NativeTransport {
        http: reqwest::Client,
    }

    impl NativeTransport {
        pub fn with_timeouts(
            connect_timeout: Duration,
            read_timeout: Duration,
        ) -> Result<Self, SyncError> {
            let http = reqwest::Client::builder()
                .connect_timeout(connect_timeout)
                .read_timeout(read_timeout)
                .build()
                .map_err(|e| SyncError::Transport(e.to_string()))?;
            Ok(Self { http })
        }

        pub fn with_http_client(http: reqwest::Client) -> Self {
            Self { http }
        }
    }

    impl Transport for NativeTransport {
        fn http(&self, req: HttpRequest) -> TransportFuture<'_, Result<HttpResponse, SyncError>> {
            let client = self.http.clone();
            Box::pin(async move {
                let method = match req.method {
                    HttpMethod::Get => reqwest::Method::GET,
                    HttpMethod::Post => reqwest::Method::POST,
                    HttpMethod::Put => reqwest::Method::PUT,
                };
                let path = url::Url::parse(&req.url)
                    .map(|u| u.path().to_owned())
                    .unwrap_or_else(|_| req.url.clone());
                let label = format!("{} {path}", req.method);

                let mut builder = client.request(method, &req.url);
                for (name, value) in req.headers {
                    builder = builder.header(name, value);
                }
                if let Some(body) = req.body {
                    builder = builder.body(body);
                }

                let resp = builder
                    .send()
                    .await
                    .map_err(|e| SyncError::Transport(format!("{label}: {e}")))?;
                let status = resp.status().as_u16();
                let retry_after = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                let body = resp
                    .bytes()
                    .await
                    .map_err(|e| SyncError::Transport(format!("{label}: {e}")))?
                    .to_vec();

                Ok(HttpResponse {
                    status,
                    retry_after,
                    body,
                })
            })
        }

        fn connect_ws(
            &self,
            url: String,
            connect_timeout: Duration,
        ) -> TransportFuture<'_, Result<WsConnection, SyncError>> {
            Box::pin(async move {
                let ws_path = url::Url::parse(&url)
                    .map(|u| u.path().to_owned())
                    .unwrap_or_else(|_| url.clone());
                let connect_timeout = connect_timeout.max(Duration::from_millis(10));
                let (ws_stream, _response) =
                    tokio::time::timeout(connect_timeout, connect_async(url.as_str()))
                        .await
                        .map_err(|_| {
                            SyncError::Transport(format!(
                                "GET {ws_path}: websocket connect timed out"
                            ))
                        })?
                        .map_err(map_connect_error)?;

                let (out_tx, mut out_rx) = mpsc::channel::<WsOutgoing>(WS_CHANNEL_CAPACITY);
                let (in_tx, in_rx) =
                    mpsc::channel::<Result<WsIncoming, SyncError>>(WS_CHANNEL_CAPACITY);

                tokio::spawn(async move {
                    let (mut sink, mut stream) = ws_stream.split();
                    loop {
                        tokio::select! {
                            outgoing = out_rx.recv() => match outgoing {
                                Some(WsOutgoing::Text(text)) => {
                                    if let Err(err) = sink.send(Message::Text(text.into())).await {
                                        let _ = in_tx.send(Err(SyncError::Transport(err.to_string()))).await;
                                        break;
                                    }
                                }
                                Some(WsOutgoing::Pong(payload)) => {
                                    if let Err(err) = sink.send(Message::Pong(payload.into())).await {
                                        let _ = in_tx.send(Err(SyncError::Transport(err.to_string()))).await;
                                        break;
                                    }
                                }
                                Some(WsOutgoing::Close) | None => {
                                    let _ = tokio::time::timeout(
                                        Duration::from_secs(1),
                                        sink.send(Message::Close(None)),
                                    ).await;
                                    break;
                                }
                            },
                            incoming = stream.next() => match incoming {
                                Some(Ok(Message::Text(text))) => {
                                    if in_tx.send(Ok(WsIncoming::Text(text.to_string()))).await.is_err() {
                                        break;
                                    }
                                }
                                Some(Ok(Message::Ping(payload))) => {
                                    if in_tx.send(Ok(WsIncoming::Ping(payload.to_vec()))).await.is_err() {
                                        break;
                                    }
                                }
                                Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {
                                    if in_tx.send(Ok(WsIncoming::Pong)).await.is_err() {
                                        break;
                                    }
                                }
                                Some(Ok(Message::Binary(_))) => {
                                    let _ = in_tx
                                        .send(Err(SyncError::InvalidResponse(
                                            "unexpected binary websocket frame".into(),
                                        )))
                                        .await;
                                    break;
                                }
                                Some(Ok(Message::Close(frame))) => {
                                    let (code, reason) = match frame {
                                        Some(f) => {
                                            let code: u16 = f.code.into();
                                            let reason = if f.reason.is_empty() {
                                                format!("{code}")
                                            } else {
                                                format!("{code} ({})", f.reason)
                                            };
                                            (Some(code), reason)
                                        }
                                        None => (None, "server closed connection".into()),
                                    };
                                    let _ = in_tx.send(Ok(WsIncoming::Closed { code, reason })).await;
                                    break;
                                }
                                Some(Err(err)) => {
                                    let _ = in_tx.send(Err(SyncError::Disconnected(err.to_string()))).await;
                                    break;
                                }
                                None => {
                                    let _ = in_tx
                                        .send(Err(SyncError::Disconnected(
                                            "websocket stream ended".into(),
                                        )))
                                        .await;
                                    break;
                                }
                            }
                        }
                    }
                });

                Ok(WsConnection {
                    tx: out_tx,
                    rx: in_rx,
                })
            })
        }
    }

    pub(crate) fn map_connect_error(err: tungstenite::Error) -> SyncError {
        match err {
            tungstenite::Error::Http(resp) => {
                let status = resp.status().as_u16();
                let retry_after = parse_retry_after(
                    resp.headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()),
                );
                let body = resp.body().as_deref().unwrap_or(&[]);
                if !body.is_empty() {
                    return error_from_http(status, retry_after, body);
                }
                // tungstenite stops reading after the response headers when a server
                // flushes headers before the body (as workerd/Cloudflare Workers does),
                // leaving `body` empty. Fall back to the protocol's 1:1 HTTP status mapping.
                if let Some(code) = code_from_status(status) {
                    return SyncError::Relay {
                        code,
                        message: resp
                            .status()
                            .canonical_reason()
                            .unwrap_or("websocket upgrade rejected")
                            .to_owned(),
                        status,
                        retry_after,
                    };
                }
                error_from_http(status, retry_after, body)
            }
            other => SyncError::Transport(other.to_string()),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use native::map_connect_error;
#[cfg(not(target_arch = "wasm32"))]
pub use native::NativeTransport;

#[cfg(target_arch = "wasm32")]
mod browser {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use js_sys::{Function, Promise, Reflect, Uint8Array};
    use tokio::sync::{mpsc, oneshot};
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::{spawn_local, JsFuture};
    use web_sys::{
        AbortController, CloseEvent, ErrorEvent, Headers, MessageEvent, Request, RequestInit,
        RequestMode, Response, WebSocket,
    };

    use crate::runtime;
    use crate::SyncError;

    use super::{
        HttpRequest, HttpResponse, Transport, TransportFuture, WsConnection, WsIncoming, WsOutgoing,
    };

    const WS_CHANNEL_CAPACITY: usize = 64;

    /// Browser HTTP/WebSocket transport backed by `globalThis.fetch` and
    /// `WebSocket`, usable in both MV3 service workers and extension pages.
    #[derive(Debug, Default, Clone, Copy)]
    pub struct BrowserTransport;

    impl BrowserTransport {
        pub fn new() -> Self {
            Self
        }
    }

    fn js_err(err: JsValue) -> String {
        if let Some(s) = err.as_string() {
            return s;
        }
        if let Ok(msg) = Reflect::get(&err, &JsValue::from_str("message")) {
            if let Some(s) = msg.as_string() {
                return s;
            }
        }
        format!("{err:?}")
    }

    impl Transport for BrowserTransport {
        fn http(&self, req: HttpRequest) -> TransportFuture<'_, Result<HttpResponse, SyncError>> {
            Box::pin(async move {
                let (done_tx, done_rx) = oneshot::channel::<Result<HttpResponse, SyncError>>();
                let (cancel_tx, cancel_rx) = oneshot::channel::<()>();

                spawn_local(async move {
                    let result = run_fetch(req, cancel_rx).await;
                    let _ = done_tx.send(result);
                });

                let _cancel = cancel_tx;
                done_rx
                    .await
                    .map_err(|_| SyncError::Transport("browser fetch task cancelled".into()))?
            })
        }

        fn connect_ws(
            &self,
            url: String,
            connect_timeout: Duration,
        ) -> TransportFuture<'_, Result<WsConnection, SyncError>> {
            Box::pin(async move {
                let ws_path = url::Url::parse(&url)
                    .map(|u| u.path().to_owned())
                    .unwrap_or_else(|_| url.clone());
                let (open_tx, open_rx) = oneshot::channel::<Result<WsConnection, SyncError>>();
                let (cancel_tx, cancel_rx) = oneshot::channel::<()>();

                spawn_local(async move {
                    run_ws(url, ws_path, connect_timeout, open_tx, cancel_rx).await;
                });

                let _cancel = cancel_tx;
                open_rx
                    .await
                    .map_err(|_| SyncError::Transport("browser websocket task cancelled".into()))?
            })
        }
    }

    async fn run_fetch(
        req: HttpRequest,
        cancel_rx: oneshot::Receiver<()>,
    ) -> Result<HttpResponse, SyncError> {
        let path = url::Url::parse(&req.url)
            .map(|u| u.path().to_owned())
            .unwrap_or_else(|_| req.url.clone());
        let label = format!("{} {path}", req.method);

        let controller = AbortController::new().map_err(|e| {
            SyncError::Transport(format!("{label}: AbortController: {}", js_err(e)))
        })?;
        let init = RequestInit::new();
        init.set_method(req.method.as_str());
        init.set_mode(RequestMode::Cors);
        init.set_signal(Some(&controller.signal()));

        let headers = Headers::new()
            .map_err(|e| SyncError::Transport(format!("{label}: Headers: {}", js_err(e))))?;
        for (name, value) in &req.headers {
            headers.set(name, value).map_err(|e| {
                SyncError::Transport(format!("{label}: header {name}: {}", js_err(e)))
            })?;
        }
        init.set_headers(&headers);

        if let Some(body) = &req.body {
            let arr = Uint8Array::from(body.as_slice());
            init.set_body(&arr.into());
        }

        let request = Request::new_with_str_and_init(&req.url, &init)
            .map_err(|e| SyncError::Transport(format!("{label}: Request: {}", js_err(e))))?;

        let global = js_sys::global();
        let fetch_val = Reflect::get(&global, &JsValue::from_str("fetch"))
            .map_err(|e| SyncError::Transport(format!("{label}: global fetch: {}", js_err(e))))?;
        let fetch_fn = fetch_val.dyn_into::<Function>().map_err(|_| {
            SyncError::Transport(format!("{label}: global fetch is not a function"))
        })?;

        let promise_val = fetch_fn
            .call1(&global, &request)
            .map_err(|e| SyncError::Transport(format!("{label}: fetch call: {}", js_err(e))))?;
        let promise = promise_val.dyn_into::<Promise>().map_err(|_| {
            SyncError::Transport(format!("{label}: fetch did not return a Promise"))
        })?;

        let deadline = req
            .read_timeout
            .max(req.connect_timeout)
            .max(Duration::from_secs(1));

        let resp_val = tokio::select! {
            biased;
            res = JsFuture::from(promise) => {
                res.map_err(|e| SyncError::Transport(format!("{label}: {}", js_err(e))))?
            }
            _ = runtime::sleep(deadline) => {
                controller.abort();
                return Err(SyncError::Transport(format!("{label}: request timed out")));
            }
            _ = cancel_rx => {
                controller.abort();
                return Err(SyncError::Transport(format!("{label}: request cancelled")));
            }
        };

        let response = resp_val
            .dyn_into::<Response>()
            .map_err(|_| SyncError::Transport(format!("{label}: invalid Response object")))?;
        let status = response.status();
        let retry_after = response.headers().get("retry-after").ok().flatten();

        let buf_promise = response
            .array_buffer()
            .map_err(|e| SyncError::Transport(format!("{label}: body read: {}", js_err(e))))?;
        let buf_val = tokio::select! {
            biased;
            res = JsFuture::from(buf_promise) => {
                res.map_err(|e| SyncError::Transport(format!("{label}: body read: {}", js_err(e))))?
            }
            _ = runtime::sleep(req.read_timeout.max(Duration::from_secs(1))) => {
                controller.abort();
                return Err(SyncError::Transport(format!("{label}: body read timed out")));
            }
        };
        let body = Uint8Array::new(&buf_val).to_vec();

        Ok(HttpResponse {
            status,
            retry_after,
            body,
        })
    }

    async fn run_ws(
        url: String,
        ws_path: String,
        connect_timeout: Duration,
        open_tx: oneshot::Sender<Result<WsConnection, SyncError>>,
        cancel_rx: oneshot::Receiver<()>,
    ) {
        let ws = match WebSocket::new(&url) {
            Ok(ws) => ws,
            Err(e) => {
                let _ = open_tx.send(Err(SyncError::Transport(format!(
                    "GET {ws_path}: WebSocket: {}",
                    js_err(e)
                ))));
                return;
            }
        };

        let (out_tx, mut out_rx) = mpsc::channel::<WsOutgoing>(WS_CHANNEL_CAPACITY);
        let (in_tx, in_rx) = mpsc::channel::<Result<WsIncoming, SyncError>>(WS_CHANNEL_CAPACITY);
        let (opened_tx, opened_rx) = oneshot::channel::<Result<(), SyncError>>();
        let (closed_tx, closed_rx) = oneshot::channel::<()>();

        let opened_cell = Rc::new(RefCell::new(Some(opened_tx)));
        let closed_cell = Rc::new(RefCell::new(Some(closed_tx)));

        let onopen = {
            let opened = Rc::clone(&opened_cell);
            Closure::wrap(Box::new(move || {
                if let Some(tx) = opened.borrow_mut().take() {
                    let _ = tx.send(Ok(()));
                }
            }) as Box<dyn FnMut()>)
        };

        let onmessage = {
            let in_tx = in_tx.clone();
            Closure::wrap(Box::new(move |ev: MessageEvent| {
                let data = ev.data();
                if let Some(text) = data.as_string() {
                    let _ = in_tx.try_send(Ok(WsIncoming::Text(text)));
                } else {
                    let _ = in_tx.try_send(Err(SyncError::InvalidResponse(
                        "unexpected binary websocket frame".into(),
                    )));
                }
            }) as Box<dyn FnMut(MessageEvent)>)
        };

        let onerror = {
            let opened = Rc::clone(&opened_cell);
            let path = ws_path.clone();
            Closure::wrap(Box::new(move |_ev: ErrorEvent| {
                if let Some(tx) = opened.borrow_mut().take() {
                    let _ = tx.send(Err(SyncError::Transport(format!(
                        "GET {path}: websocket error"
                    ))));
                }
            }) as Box<dyn FnMut(ErrorEvent)>)
        };

        let onclose = {
            let opened = Rc::clone(&opened_cell);
            let closed = Rc::clone(&closed_cell);
            let in_tx = in_tx.clone();
            let path = ws_path.clone();
            Closure::wrap(Box::new(move |ev: CloseEvent| {
                let code = ev.code();
                let reason = ev.reason();
                let formatted = if reason.is_empty() {
                    format!("{code}")
                } else {
                    format!("{code} ({reason})")
                };
                if let Some(tx) = opened.borrow_mut().take() {
                    let _ = tx.send(Err(SyncError::Transport(format!(
                        "GET {path}: websocket closed before open ({formatted})"
                    ))));
                } else {
                    let _ = in_tx.try_send(Ok(WsIncoming::Closed {
                        code: Some(code),
                        reason: formatted,
                    }));
                }
                if let Some(tx) = closed.borrow_mut().take() {
                    let _ = tx.send(());
                }
            }) as Box<dyn FnMut(CloseEvent)>)
        };

        ws.set_onopen(Some(onopen.as_ref().unchecked_ref()));
        ws.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
        ws.set_onerror(Some(onerror.as_ref().unchecked_ref()));
        ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));

        let connect_timeout = connect_timeout.max(Duration::from_millis(10));
        let open_result = tokio::select! {
            biased;
            res = opened_rx => res.unwrap_or_else(|_| Err(SyncError::Transport(format!("GET {ws_path}: websocket closed")))),
            _ = runtime::sleep(connect_timeout) => Err(SyncError::Transport(format!("GET {ws_path}: websocket connect timed out"))),
            _ = cancel_rx => Err(SyncError::Transport(format!("GET {ws_path}: websocket connect cancelled"))),
        };

        if let Err(err) = open_result {
            ws.set_onopen(None);
            ws.set_onmessage(None);
            ws.set_onerror(None);
            ws.set_onclose(None);
            let _ = ws.close();
            let _ = open_tx.send(Err(err));
            drop((onopen, onmessage, onerror, onclose));
            return;
        }

        if open_tx
            .send(Ok(WsConnection {
                tx: out_tx,
                rx: in_rx,
            }))
            .is_err()
        {
            ws.set_onopen(None);
            ws.set_onmessage(None);
            ws.set_onerror(None);
            ws.set_onclose(None);
            let _ = ws.close();
            drop((onopen, onmessage, onerror, onclose));
            return;
        }

        // Keep handlers alive and forward outgoing frames until the peer or
        // caller closes the socket.
        tokio::pin!(closed_rx);
        loop {
            tokio::select! {
                _ = &mut closed_rx => break,
                outgoing = out_rx.recv() => match outgoing {
                    Some(WsOutgoing::Text(text)) => {
                        if let Err(err) = ws.send_with_str(&text) {
                            let _ = in_tx
                                .try_send(Err(SyncError::Transport(js_err(err))));
                            break;
                        }
                    }
                    Some(WsOutgoing::Pong(_)) => {
                        // Browsers reply to WebSocket control pings automatically.
                    }
                    Some(WsOutgoing::Close) | None => {
                        let _ = ws.close();
                        break;
                    }
                }
            }
        }

        ws.set_onopen(None);
        ws.set_onmessage(None);
        ws.set_onerror(None);
        ws.set_onclose(None);
        let _ = ws.close();
        drop((onopen, onmessage, onerror, onclose));
    }
}

#[cfg(target_arch = "wasm32")]
pub use browser::BrowserTransport;
