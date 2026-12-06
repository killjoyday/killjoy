//! Pruning on the relay: the watermark a device sends, when it sends it, and
//! what it does with prune records that name a stream they shouldn't.

use std::sync::{Arc, Mutex};

use mast_api::DecideQuery;
use mast_crypto::{sign_payload, Identity, Signed};
use mast_model::{ClientKind, EventId, GrantPayload, PrunePayload, StreamClass, TimeMs};
use mast_store::StoredGrant;
use mast_sync::RegisteredPrune;

use super::*;
use crate::account::{device_rule_caps, device_streams};
use crate::clock::{Clock, FakeClock};
use crate::node::NodeConfig;
use crate::testing::FakePlatform;

const YOUTUBE: &str = "com.google.android.youtube";
/// 2026-12-01T10:00:00Z.
const START: TimeMs = TimeMs(1_796_119_200_000);
const MINUTE: i64 = 60_000;

struct Fixture {
    dir: tempfile::TempDir,
    clock: FakeClock,
    platform: Arc<FakePlatform>,
    node: Node,
}

fn open_in(dir: &std::path::Path, clock: &FakeClock, platform: &Arc<FakePlatform>) -> Node {
    let config = NodeConfig::new(dir, "test device", "Etc/UTC", platform.clone())
        .with_clock(Arc::new(clock.clone()));
    Node::open(config).expect("open the node")
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let clock = FakeClock::new(START);
    let platform = FakePlatform::new(&["block", "lock_out", "inform"]);
    let node = open_in(dir.path(), &clock, &platform);
    Fixture {
        dir,
        clock,
        platform,
        node,
    }
}

impl Fixture {
    /// Lets `ms` pass, ticking every 15 seconds as `Node::run` does.
    async fn pass(&self, ms: i64) {
        let mut left = ms;
        while left > 0 {
            let step = left.min(15_000);
            self.clock.advance(step);
            self.node.tick().await.expect("tick");
            left -= step;
        }
        self.node.flush_outbox().await.expect("flush");
    }

    async fn front(&self, app: &str) {
        let at = self.node.status().await.expect("status").now;
        self.node
            .observe(FakePlatform::foreground(at, app))
            .await
            .expect("observe");
    }

    async fn allowed(&self, app: &str) -> bool {
        self.node
            .decide(DecideQuery {
                app: Some(app.into()),
                domain: None,
            })
            .await
            .expect("decide")
            .allowed
    }

    /// Points the stored account at `relay` and reopens, so the node sends
    /// to it.
    fn reopen_at(&mut self, relay: String) {
        {
            let mut st = self.node.state().unwrap();
            st.account.settings.relay = Some(relay);
            st.account.save(&st.store).unwrap();
        }
        self.node = open_in(self.dir.path(), &self.clock, &self.platform);
    }
}

/// What a stub relay was sent: the path of each request and its body.
type Requests = Arc<Mutex<Vec<(String, String)>>>;

/// A stub relay: `POST …/prunes` gets `prune_status` and `prune_body`,
/// `GET /v1/time` the time, anything else `507 quota_exceeded`. Records every request.
async fn stub_relay(prune_status: u16, prune_body: &'static str) -> (String, Requests) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests: Requests = Arc::default();
    let seen = requests.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut data = Vec::new();
                let mut buf = [0u8; 8192];
                // Read the head, then as much body as Content-Length says.
                let (head_end, length) = loop {
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    data.extend_from_slice(&buf[..n]);
                    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                        let length = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (end + 4, length);
                    }
                };
                while data.len() < head_end + length {
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    data.extend_from_slice(&buf[..n]);
                }
                let head = String::from_utf8_lossy(&data[..head_end]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                let body = String::from_utf8_lossy(&data[head_end..]).to_string();
                let (status, reply) = if path.ends_with("/prunes") {
                    (prune_status, prune_body)
                } else if path.ends_with("/v1/time") {
                    (200, r#"{"now":1796000000000}"#)
                } else {
                    (
                        507,
                        r#"{"error":{"code":"quota_exceeded","message":"client storage quota exceeded"}}"#,
                    )
                };
                seen.lock().unwrap().push((path, body));
                let response = format!(
                    "HTTP/1.1 {status} Stub\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), requests)
}

const FREED: &str = r#"{"registered_at":1796119200000,"events":3,"bytes":2100,"tombstones":1,"client_bytes":9000,"account_bytes":20000}"#;

fn prunes_sent(requests: &Requests) -> Vec<String> {
    requests
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| path.ends_with("/prunes"))
        .map(|(_, body)| {
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            body["prune"].as_str().unwrap().to_owned()
        })
        .collect()
}

/// The watermark covers only what this device has already deleted from its
/// own store: after 100 days, the first days' events are gone below it and
/// every event the device keeps is at or above it.
#[tokio::test]
async fn the_watermark_is_the_oldest_detail_event_this_device_still_keeps() {
    let f = fixture();
    let mut first: Option<EventId> = None;
    for day in 0..100 {
        let day_start = START.plus(day * TimeMs::DAY);
        let jump = day_start.since(f.clock.now());
        if jump > 0 {
            f.clock.advance(jump);
        }
        f.front(YOUTUBE).await;
        f.pass(2 * MINUTE).await;
        f.front("org.example.notes").await;
        f.pass(MINUTE).await;
        if first.is_none() {
            let st = f.node.state().unwrap();
            let me = st.me().clone();
            let detail = st.account.stream(StreamClass::Detail, Some(&me));
            let lowest = st.store.lowest_seq(&detail, &me).unwrap();
            first = st
                .store
                .query_events(&mast_store::EventQuery::new().stream(detail).sender(me))
                .unwrap()
                .into_iter()
                .find(|e| e.seq == lowest)
                .map(|e| e.id);
        }
    }
    f.node.prune().await.unwrap();

    let st = f.node.state().unwrap();
    let me = st.me().clone();
    let detail = st.account.stream(StreamClass::Detail, Some(&me));
    let watermark = st.prune_watermark(st.now()).unwrap();
    assert_eq!(watermark.client, me);
    assert_eq!(watermark.stream, detail);
    assert_eq!(watermark.account, st.account.id);

    let kept = st
        .store
        .query_events(
            &mast_store::EventQuery::new()
                .stream(detail.clone())
                .sender(me.clone()),
        )
        .unwrap();
    assert!(!kept.is_empty());
    assert!(kept
        .iter()
        .filter_map(|e| e.seq)
        .all(|seq| seq >= watermark.before));
    // The oldest it keeps is within its 90 days of history; older ones went.
    let oldest = kept.iter().map(|e| e.body.time).min().unwrap();
    assert!(st.now().since(oldest) <= 90 * TimeMs::DAY);
    let first = first.expect("day 0 recorded a detail event");
    assert!(st.store.get_event(&first).unwrap().is_none());
    assert!(watermark.before > 1);
}

/// A device with no relay, or a relay from before pruning, sends nothing
/// that matters; one with a relay signs its watermark for its own `detail`
/// stream, and sends it again after a quota refusal at most once an hour.
#[tokio::test]
async fn the_watermark_is_signed_sent_and_resent_after_quota_refusals() {
    let mut f = fixture();
    assert_eq!(f.node.send_prune_watermark().await.unwrap(), None);

    // A relay from before pruning answers not_found: nothing to do.
    let (old_relay, _) = stub_relay(
        404,
        r#"{"error":{"code":"not_found","message":"no such route"}}"#,
    )
    .await;
    f.reopen_at(old_relay);
    assert_eq!(f.node.send_prune_watermark().await.unwrap(), None);

    let (relay, requests) = stub_relay(201, FREED).await;
    f.reopen_at(relay);
    let freed = f.node.send_prune_watermark().await.unwrap().unwrap();
    assert_eq!((freed.events, freed.bytes, freed.tombstones), (3, 2100, 1));

    let sent = prunes_sent(&requests);
    assert_eq!(sent.len(), 1);
    {
        let st = f.node.state().unwrap();
        let record = Signed::<PrunePayload>::parse(&sent[0], &st.account.id).unwrap();
        record.verify(st.account.identity.sign_key()).unwrap();
        let expected = st.prune_watermark(st.now()).unwrap();
        assert_eq!(record.payload.client, *st.me());
        assert_eq!(
            record.payload.stream,
            st.account.stream(StreamClass::Detail, Some(st.me()))
        );
        assert_eq!(record.payload.before, expected.before);
        // Stamped with the relay's time, not the device's estimate.
        assert_eq!(record.payload.issued_at, TimeMs(1_796_000_000_000));
    }

    // A rule to send, which the stub refuses for quota. Whether adding it
    // reports the refusal doesn't matter here; the rule waits in the outbox.
    let _ = f
        .node
        .add_rule(
            serde_json::from_value(serde_json::json!({
                "kind": "block",
                "name": "No youtube",
                "target": { "any": [{ "app": YOUTUBE }] },
                "action": [{ "do": "block", "close": true }],
            }))
            .unwrap(),
        )
        .await;
    let refused = f.node.flush_outbox().await.unwrap_err();
    // The watermark went out a moment ago, so not again yet.
    assert!(!f.node.prune_after_quota_refusal(&refused).await);
    assert_eq!(prunes_sent(&requests).len(), 1);
    f.clock.advance(TimeMs::HOUR);
    assert!(f.node.prune_after_quota_refusal(&refused).await);
    assert_eq!(prunes_sent(&requests).len(), 2);
    assert!(!f.node.prune_after_quota_refusal(&refused).await);
    // Other refusals don't trigger it.
    f.clock.advance(TimeMs::HOUR);
    assert!(
        !f.node
            .prune_after_quota_refusal(&NodeError::Unavailable("offline".into()))
            .await
    );
    assert_eq!(prunes_sent(&requests).len(), 2);
    // Nothing waiting to be sent was dropped.
    let outbox = f
        .node
        .state()
        .unwrap()
        .store
        .take_outbox_batch(100)
        .unwrap();
    assert!(!outbox.is_empty());
}

/// The relay can't tell `detail` from `rules`, so devices check: a device
/// that asked to prune anything but its own `detail` stream counts as
/// missing rules for good, which blocks everything.
#[tokio::test]
async fn a_prune_of_another_stream_blocks_everything_for_good() {
    let f = fixture();
    let other = Identity::generate();
    let (rules, other_detail, registered) = {
        let mut st = f.node.state().unwrap();
        let grant = sign_payload(
            &st.account.identity,
            &GrantPayload {
                v: mast_model::GRANT_VERSION,
                account: st.account.id.clone(),
                client: other.client_id().clone(),
                sign_key: other.sign_key().to_b64(),
                enc_key: other.enc_key().to_b64(),
                kind: ClientKind::Device,
                person: st.account.person.clone(),
                person_key: st.account.person_key().unwrap(),
                streams: device_streams(),
                rules: Some(device_rule_caps()),
                issue: true,
                issued_at: START,
                expires_at: None,
                issuer: st.me().clone(),
            },
        );
        let grant = StoredGrant {
            grant,
            registered_at: START,
        };
        st.store
            .put_grants_and_revocations(std::slice::from_ref(&grant), &[])
            .unwrap();
        st.account.add_grants(&[grant]).unwrap();
        st.refresh_facts();
        (
            st.account.stream(StreamClass::Rules, None),
            st.account
                .stream(StreamClass::Detail, Some(other.client_id())),
            START.plus(MINUTE),
        )
    };
    let account = f.node.state().unwrap().account.id.clone();
    let record = |stream: &mast_model::StreamId| RegisteredPrune {
        prune: sign_payload(
            &other,
            &PrunePayload {
                v: 1,
                account: account.clone(),
                client: other.client_id().clone(),
                stream: stream.clone(),
                before: 100,
                issued_at: registered,
            },
        ),
        registered_at: registered,
    };
    assert!(f.allowed(YOUTUBE).await);

    // Its own detail stream is fine.
    {
        let mut st = f.node.state().unwrap();
        assert!(!st.note_prunes(&[record(&other_detail)]).unwrap());
        st.refresh_facts();
        assert!(st.facts.rules_missing.is_empty());
    }
    assert!(f.allowed(YOUTUBE).await);

    // A record the relay made up, signed by someone else, is ignored.
    {
        let mut st = f.node.state().unwrap();
        let mut forged = record(&rules);
        let (payload, _) = forged.prune.split_once('.').unwrap();
        forged.prune = format!("{payload}.{}", st.account.identity.sign_b64(b"anything"));
        assert!(!st.note_prunes(&[forged]).unwrap());
        st.refresh_facts();
        assert!(st.facts.rules_missing.is_empty());
    }

    // The rules stream is not.
    {
        let mut st = f.node.state().unwrap();
        assert!(st.note_prunes(&[record(&rules)]).unwrap());
        st.refresh_facts();
        assert!(st.facts.rules_missing.contains(other.client_id()));
    }
    assert!(!f.allowed(YOUTUBE).await);

    // It stays so when the relay stops listing the record, and after a
    // restart.
    {
        let mut st = f.node.state().unwrap();
        assert!(!st.note_prunes(&[]).unwrap());
        st.refresh_facts();
        assert!(st.facts.rules_missing.contains(other.client_id()));
    }
    let reopened = open_in(f.dir.path(), &f.clock, &f.platform);
    assert!(reopened
        .state()
        .unwrap()
        .facts
        .rules_missing
        .contains(other.client_id()));
    assert!(
        !reopened
            .decide(DecideQuery {
                app: Some(YOUTUBE.into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    );
}
