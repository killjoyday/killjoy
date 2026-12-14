//! One outstanding call per negotiated connection. The receive task alone
//! owns the channel. Dropping it releases any waiting caller to retry HTTP.
use crate::{
    runtime,
    transport::{HttpMethod, HttpResponse, WsOutgoing},
};
use killjoy_crypto::RequestAuth;
use killjoy_model::{SocketOp, SocketRequest, SocketResult, SOCKET_REQUEST_LIMIT};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Default)]
pub(crate) struct Requests(Arc<Mutex<Weak<Channel>>>);

struct Pending {
    next: u32,
    call: Option<(u32, oneshot::Sender<SocketResult>)>,
}

pub(crate) struct Channel {
    prefix: String,
    sink: mpsc::Sender<WsOutgoing>,
    pending: Mutex<Pending>,
}

impl Requests {
    pub(crate) fn offer(&self, prefix: String, sink: mpsc::Sender<WsOutgoing>) -> Arc<Channel> {
        let channel = Arc::new(Channel {
            prefix,
            sink,
            pending: Mutex::new(Pending {
                next: 0,
                call: None,
            }),
        });
        if let Ok(mut current) = self.0.lock() {
            *current = Arc::downgrade(&channel);
        }
        channel
    }

    pub(crate) async fn try_call(
        &self,
        method: HttpMethod,
        target: &str,
        auth: &RequestAuth,
        body: &[u8],
        timeout: Duration,
    ) -> Option<HttpResponse> {
        let rx = {
            let channel = self.0.lock().ok()?.upgrade()?;
            let op = match (method, target.strip_prefix(&channel.prefix)?) {
                (HttpMethod::Post, "events") => SocketOp::Events,
                (HttpMethod::Get, "grants") => SocketOp::Grants,
                (HttpMethod::Get, "streams") => SocketOp::Streams,
                _ => return None,
            };
            let mut pending = channel.pending.lock().ok()?;
            if body.len() > SOCKET_REQUEST_LIMIT
                || pending.call.as_ref().is_some_and(|(_, tx)| !tx.is_closed())
            {
                return None;
            }
            pending.next = pending.next.checked_add(1)?;
            let id = pending.next;
            let frame = serde_json::to_string(&SocketRequest {
                id,
                op,
                time: auth.time,
                signature: auth.signature.clone(),
                body: std::str::from_utf8(body).ok()?.to_owned(),
            })
            .ok()?;
            if frame.len() > SOCKET_REQUEST_LIMIT {
                return None;
            }
            let (tx, rx) = oneshot::channel();
            channel.sink.try_send(WsOutgoing::Text(frame)).ok()?;
            pending.call = Some((id, tx));
            rx
        };
        let reply = runtime::timeout(timeout.min(Duration::from_secs(3)), rx)
            .await
            .ok()?
            .ok()?;
        if reply.status == 0 {
            return None;
        }
        Some(HttpResponse {
            status: reply.status,
            retry_after: reply.retry_after,
            body: reply.body.into_bytes(),
        })
    }
}

impl Channel {
    pub(crate) fn complete(&self, result: SocketResult) {
        if let Ok(mut pending) = self.pending.lock() {
            if pending
                .call
                .as_ref()
                .is_some_and(|(id, _)| *id == result.id)
            {
                if let Some((_, tx)) = pending.call.take() {
                    let _ = tx.send(result);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use killjoy_crypto::{verify_request, SignPublicKey};

    #[test]
    fn shared_frames_are_http_signatures() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../../../testdata/vectors/socket.json")).unwrap();
        let key = SignPublicKey::from_b64(v["sign_key"].as_str().unwrap()).unwrap();
        for value in v["frames"].as_array().unwrap() {
            let frame: SocketRequest = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(&serde_json::to_value(&frame).unwrap(), value);
            let auth = RequestAuth {
                client: serde_json::from_value(v["client"].clone()).unwrap(),
                time: frame.time,
                signature: frame.signature,
            };
            let path = format!(
                "/v1/accounts/{}/{}",
                v["account"].as_str().unwrap(),
                value["op"].as_str().unwrap()
            );
            let method = if frame.op == SocketOp::Events {
                "POST"
            } else {
                "GET"
            };
            verify_request(
                &auth,
                &key,
                method,
                &path,
                frame.body.as_bytes(),
                frame.time,
            )
            .unwrap();
        }
    }

    #[tokio::test]
    async fn busy_wrong_account_stale_reply_and_disconnect_fall_back() {
        let calls = Requests::default();
        let (tx, mut rx) = mpsc::channel(1);
        let connection = calls.offer("/a/".into(), tx);
        let auth = killjoy_crypto::sign_request(
            &killjoy_crypto::Identity::generate(),
            "GET",
            "/a/grants",
            killjoy_model::TimeMs(1),
            b"",
        );
        let get = |path| calls.try_call(HttpMethod::Get, path, &auth, b"", Duration::from_secs(1));
        assert!(get("/b/grants").await.is_none());
        let (reply, ()) = tokio::join!(get("/a/grants"), async {
            let Some(WsOutgoing::Text(text)) = rx.recv().await else {
                panic!()
            };
            let frame: SocketRequest = serde_json::from_str(&text).unwrap();
            let complete = |id| {
                connection.complete(SocketResult {
                    id,
                    status: 429,
                    body: String::new(),
                    retry_after: Some("4".into()),
                })
            };
            complete(frame.id + 1);
            assert!(get("/a/grants").await.is_none());
            complete(frame.id);
        });
        let reply = reply.unwrap();
        assert_eq!(reply.status, 429);
        assert_eq!(reply.retry_after.as_deref(), Some("4"));
        let (lost, ()) = tokio::join!(get("/a/grants"), async {
            assert!(rx.recv().await.is_some());
            drop(connection);
        });
        assert!(lost.is_none());
        assert!(get("/a/grants").await.is_none());
    }
}
