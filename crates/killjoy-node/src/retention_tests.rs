//! Pruning on the relay: the watermark a device sends, when it sends it, and
//! what it does with prune records that name a stream they shouldn't.

use std::sync::{Arc, Mutex};

use killjoy_api::DecideQuery;
use killjoy_crypto::{sign_payload, Identity, Signed};
use killjoy_model::{ClientKind, EventId, GrantPayload, PrunePayload, StreamClass, TimeMs};
use killjoy_store::StoredGrant;
use killjoy_sync::RegisteredPrune;

use super::*;
use crate::account::{device_rule_caps, device_streams, Account};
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
                .query_events(&killjoy_store::EventQuery::new().stream(detail).sender(me))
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
            &killjoy_store::EventQuery::new()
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
                v: killjoy_model::GRANT_VERSION,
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
    let record = |stream: &killjoy_model::StreamId| RegisteredPrune {
        prune: sign_payload(
            &other,
            &PrunePayload {
                v: 1,
                account: account.clone(),
                client: other.client_id().clone(),
                stream: stream.clone(),
                before: 100,
                issued_at: registered,
                issuer: None,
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

/// Adds `grant` for `subject` to the account as if the relay had listed it
/// at `at`, issued by this device.
fn add_listed_grant(
    st: &mut crate::state::State,
    subject: &Identity,
    kind: ClientKind,
    streams: std::collections::BTreeMap<String, Vec<killjoy_model::StreamOp>>,
    at: TimeMs,
) {
    let device = kind == ClientKind::Device;
    let grant = sign_payload(
        &st.account.identity,
        &GrantPayload {
            v: killjoy_model::GRANT_VERSION,
            account: st.account.id.clone(),
            client: subject.client_id().clone(),
            sign_key: subject.sign_key().to_b64(),
            enc_key: subject.enc_key().to_b64(),
            kind,
            person: st.account.person.clone(),
            person_key: st.account.person_key().unwrap(),
            streams,
            rules: device.then(device_rule_caps),
            issue: device,
            issued_at: at,
            expires_at: None,
            issuer: st.me().clone(),
        },
    );
    let grant = StoredGrant {
        grant,
        registered_at: at,
    };
    st.store
        .put_grants_and_revocations(std::slice::from_ref(&grant), &[])
        .unwrap();
    st.account.add_grants(&[grant]).unwrap();
}

/// Revokes `subject` from this device, as the relay would list it at `at`.
fn add_listed_revocation(st: &mut crate::state::State, subject: &Identity, at: TimeMs) {
    let revocation = killjoy_store::StoredRevocation {
        revocation: sign_payload(
            &st.account.identity,
            &killjoy_model::RevocationPayload {
                v: 1,
                account: st.account.id.clone(),
                client: subject.client_id().clone(),
                revoked_at: at,
                issuer: st.me().clone(),
            },
        ),
        registered_at: at,
    };
    st.store
        .put_grants_and_revocations(&[], std::slice::from_ref(&revocation))
        .unwrap();
    st.account.add_revocations(&[revocation]).unwrap();
}

/// Second review, finding 3: once an app is revoked, a device clears its own
/// `ext` stream on the relay, once, and other devices take the record in
/// without counting anyone as missing rules. A record that names anything
/// else makes its signer count as missing rules, as a misused prune does.
#[tokio::test]
async fn a_revoked_apps_own_stream_is_cleared_once() {
    use killjoy_model::StreamOp;
    let mut f = fixture();
    let app = Identity::generate();
    let old_app = Identity::generate();
    let other = Identity::generate();
    let (ext, rules, me) = {
        let mut st = f.node.state().unwrap();
        let ext = killjoy_crypto::ext_stream_for(&st.account.id, app.client_id());
        let rules = st.account.stream(StreamClass::Rules, None);
        let ops = vec![StreamOp::Append, StreamOp::Read];
        add_listed_grant(
            &mut st,
            &app,
            ClientKind::App,
            [
                (ext.to_string(), ops.clone()),
                (rules.to_string(), ops.clone()),
            ]
            .into(),
            START,
        );
        // An app from before ext ids were derived: its stream is random.
        add_listed_grant(
            &mut st,
            &old_app,
            ClientKind::App,
            [(killjoy_crypto::new_ext_stream_id().to_string(), ops)].into(),
            START,
        );
        add_listed_grant(&mut st, &other, ClientKind::Device, device_streams(), START);
        st.refresh_facts();
        (ext, rules, st.me().clone())
    };

    let (relay, requests) = stub_relay(201, FREED).await;
    f.reopen_at(relay);
    // Nothing to clear while the apps hold their grants.
    assert!(f.node.clear_revoked_streams().await.unwrap().is_empty());
    {
        let mut st = f.node.state().unwrap();
        add_listed_revocation(&mut st, &app, START.plus(MINUTE));
        add_listed_revocation(&mut st, &old_app, START.plus(MINUTE));
        st.refresh_facts();
    }
    let freed = f.node.clear_revoked_streams().await.unwrap();
    assert_eq!(freed.len(), 1);
    assert_eq!(&freed[0].0, app.client_id());
    let sent = prunes_sent(&requests);
    assert_eq!(sent.len(), 1);
    let account = {
        let st = f.node.state().unwrap();
        let record = Signed::<PrunePayload>::parse(&sent[0], &st.account.id).unwrap();
        record.verify(st.account.identity.sign_key()).unwrap();
        assert_eq!(record.payload.client, *app.client_id());
        assert_eq!(record.payload.stream, ext);
        assert_eq!(record.payload.issuer.as_ref(), Some(&me));
        assert_eq!(record.payload.before, CLEAR_ALL);
        st.account.id.clone()
    };
    // Done once: not again, and not after a restart.
    assert!(f.node.clear_revoked_streams().await.unwrap().is_empty());
    let reopened = open_in(f.dir.path(), &f.clock, &f.platform);
    assert!(reopened.clear_revoked_streams().await.unwrap().is_empty());
    assert_eq!(prunes_sent(&requests).len(), 1);

    // The listed record counts nobody as missing rules.
    let registered = START.plus(2 * MINUTE);
    {
        let mut st = f.node.state().unwrap();
        let listed = RegisteredPrune {
            prune: sent[0].clone(),
            registered_at: registered,
        };
        assert!(!st.note_prunes(&[listed]).unwrap());
        st.refresh_facts();
        assert!(st.facts.rules_missing.is_empty());
    }
    // One from another device naming the rules stream counts that device.
    let clear = |stream: &killjoy_model::StreamId| RegisteredPrune {
        prune: sign_payload(
            &other,
            &PrunePayload {
                v: 1,
                account: account.clone(),
                client: app.client_id().clone(),
                stream: stream.clone(),
                before: CLEAR_ALL,
                issued_at: registered,
                issuer: Some(other.client_id().clone()),
            },
        ),
        registered_at: registered,
    };
    let mut st = f.node.state().unwrap();
    assert!(!st.note_prunes(&[clear(&ext)]).unwrap());
    assert!(st.note_prunes(&[clear(&rules)]).unwrap());
    st.refresh_facts();
    assert!(st.facts.rules_missing.contains(other.client_id()));
    assert!(!st.facts.rules_missing.contains(app.client_id()));
}

/// Third review, finding 5: a record clearing a revoked app's stream is
/// signed for the client and the stream only; when the app was revoked is
/// the relay's word. A relay that lists the revocation after the record, or
/// withholds it, must not make this device count an honest issuer as missing
/// rules for good. Only what the issuer signed can make it misuse.
#[tokio::test]
async fn a_relay_cannot_blame_an_issuer_by_listing_its_clear_before_the_revocation() {
    use killjoy_model::StreamOp;
    let f = fixture();
    let app = Identity::generate();
    let other = Identity::generate();
    let (ext, account) = {
        let mut st = f.node.state().unwrap();
        let ext = killjoy_crypto::ext_stream_for(&st.account.id, app.client_id());
        add_listed_grant(
            &mut st,
            &app,
            ClientKind::App,
            [(ext.to_string(), vec![StreamOp::Append, StreamOp::Read])].into(),
            START,
        );
        add_listed_grant(&mut st, &other, ClientKind::Device, device_streams(), START);
        st.refresh_facts();
        (ext, st.account.id.clone())
    };
    let at = START.plus(2 * MINUTE);
    let listed = RegisteredPrune {
        prune: sign_payload(
            &other,
            &PrunePayload {
                v: 1,
                account,
                client: app.client_id().clone(),
                stream: ext,
                before: CLEAR_ALL,
                issued_at: at,
                issuer: Some(other.client_id().clone()),
            },
        ),
        registered_at: at,
    };
    let mut st = f.node.state().unwrap();
    // The revocation withheld: the record waits.
    assert!(!st.note_prunes(std::slice::from_ref(&listed)).unwrap());
    // Then listed after the record.
    add_listed_revocation(&mut st, &app, START.plus(3 * MINUTE));
    assert!(!st.note_prunes(std::slice::from_ref(&listed)).unwrap());
    st.refresh_facts();
    assert!(!st.facts.rules_missing.contains(other.client_id()));
}

/// Second review, finding 4: the device saves the cut-off for version 1
/// grants once it knows it and pins it on every load; a version 2 grant
/// listed before it doesn't move it and is recorded as tampering.
#[tokio::test]
async fn the_cut_off_for_version_1_grants_is_pinned_and_disputes_are_tamper_receipts() {
    let f = fixture();
    let pinned = {
        let st = f.node.state().unwrap();
        let first = st
            .account
            .roster
            .grants
            .first_v2()
            .expect("the root's grant is version 2");
        assert_eq!(
            st.store.kv_get_json::<TimeMs>("node/first_v2").unwrap(),
            Some(first)
        );
        first
    };
    let tablet = Identity::generate();
    {
        let mut st = f.node.state().unwrap();
        add_listed_grant(
            &mut st,
            &tablet,
            ClientKind::Device,
            device_streams(),
            pinned.plus(-MINUTE),
        );
        st.note_grant_order().unwrap();
        assert_eq!(st.account.roster.grants.first_v2(), Some(pinned));
    }
    let reopened = open_in(f.dir.path(), &f.clock, &f.platform);
    let st = reopened.state().unwrap();
    assert_eq!(st.account.roster.grants.first_v2(), Some(pinned));
    let receipts = st
        .store
        .query_events(&killjoy_store::EventQuery::new().kind("core/receipt"))
        .unwrap();
    let notes: Vec<_> = receipts
        .iter()
        .filter(|r| r.body.data["kind"] == "tamper")
        .filter_map(|r| r.body.data["detail"].as_str())
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("not followed"));
}

/// What a device joining is handed, as the fixture's root would answer a
/// phone pairing with it: a full device grant for `phone`, with the root's
/// pinned cut-off unless `first_v2` says otherwise.
fn answer_for(
    st: &crate::state::State,
    phone: &Identity,
    first_v2: Option<TimeMs>,
) -> killjoy_model::PairingResponse {
    let grant = sign_payload(
        &st.account.identity,
        &GrantPayload {
            v: killjoy_model::GRANT_VERSION,
            account: st.account.id.clone(),
            client: phone.client_id().clone(),
            sign_key: phone.sign_key().to_b64(),
            enc_key: phone.enc_key().to_b64(),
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
    killjoy_model::PairingResponse {
        relay: "http://127.0.0.1:9".into(),
        account: st.account.id.clone(),
        person: st.account.person.clone(),
        grant,
        roots: st.account.roots.clone(),
        account_secret: st.account.roster.secret.to_b64().to_string(),
        ext_stream: None,
        first_v2,
    }
}

/// The relay's listing as a joining device gets it: the root grant
/// registered at `root_at`, the phone's grant an hour after.
fn listing(
    st: &crate::state::State,
    answer: &killjoy_model::PairingResponse,
    root_at: TimeMs,
) -> Vec<StoredGrant> {
    vec![
        StoredGrant {
            grant: st.account.grant.clone(),
            registered_at: root_at,
        },
        StoredGrant {
            grant: answer.grant.clone(),
            registered_at: root_at.plus(60 * MINUTE),
        },
    ]
}

/// Question F (`docs/security.md`): a device joining pins the cut-off the
/// admitting device handed over in the pairing answer before it reads the
/// relay's listing, and joins only if the listing agrees with it. A listing
/// that moves the first version 2 grant later (as withholding it does in an
/// account upgraded from version 1) or earlier is refused, so the device
/// doesn't join; the cut-off it would have pinned is the answer's either way.
/// An answer from an older build carries no cut-off, and the device takes
/// the listing's, as before.
#[test]
fn a_joining_device_pins_the_cut_off_from_the_pairing_answer() {
    let f = fixture();
    let st = f.node.state().unwrap();
    let pinned = st
        .account
        .roster
        .grants
        .first_v2()
        .expect("a version 2 root");
    let phone = Identity::generate();
    let answer = answer_for(&st, &phone, Some(pinned));
    let join = |answer: &killjoy_model::PairingResponse, root_at: TimeMs| {
        let mut joined =
            Account::joined(phone.clone(), answer, "phone".into(), answer.relay.clone()).unwrap();
        joined.add_grants(&listing(&st, answer, root_at)).unwrap();
        let checked: Result<()> = if answer.first_v2.is_some() {
            joined.refuse_contradicted_cut_off()
        } else {
            Ok(())
        };
        (joined.roster.grants.first_v2(), checked)
    };

    let refused = |checked: Result<()>, saying: &str| match checked {
        Err(NodeError::Conflict(message)) => {
            assert!(message.contains("contradicts the cut-off"), "{message}");
            assert!(message.contains(&pinned.0.to_string()), "{message}");
            assert!(message.contains(saying), "{message}");
        }
        other => panic!("expected the join refused, got {other:?}"),
    };

    // Listed later: refused, and the handed-over cut-off is what it held.
    let (first_v2, checked) = join(&answer, pinned.plus(MINUTE));
    assert_eq!(first_v2, Some(pinned));
    refused(
        checked,
        "earliest version 2 grant it lists was registered at",
    );

    // Listed earlier: refused, naming the grant listed before it.
    let (first_v2, checked) = join(&answer, pinned.plus(-MINUTE));
    assert_eq!(first_v2, Some(pinned));
    refused(checked, "before the cut-off");

    // Listed honestly: nothing to refuse.
    let (first_v2, checked) = join(&answer, pinned);
    assert_eq!(first_v2, Some(pinned));
    assert!(checked.is_ok());

    // An older admitting device hands over nothing: the listing sets it.
    let older = answer_for(&st, &phone, None);
    let (first_v2, _) = join(&older, pinned.plus(MINUTE));
    assert_eq!(
        first_v2,
        Some(pinned.plus(MINUTE)),
        "the relay's word, as before"
    );
}

/// The cut-off a device saves is its account's. A standalone device saves
/// its own account's; joining another account, or making one, replaces it
/// (before, the first one saved stayed and was pinned on the next start,
/// so a device set up standalone yesterday and paired today needed no
/// acceptance for rules about someone else from before yesterday), and an
/// account with no version 2 grant yet drops it.
#[test]
fn joining_an_account_replaces_the_cut_off_saved_before() {
    let f = fixture();
    let phone = Identity::generate();
    let (standalone, handed) = {
        let st = f.node.state().unwrap();
        let standalone = st.account.roster.grants.first_v2().unwrap();
        let handed = standalone.plus(-30 * 24 * 60 * MINUTE);
        let answer = answer_for(&st, &phone, Some(handed));
        let joined =
            Account::joined(phone.clone(), &answer, "phone".into(), answer.relay.clone()).unwrap();
        assert_eq!(
            st.store.kv_get_json::<TimeMs>("node/first_v2").unwrap(),
            Some(standalone)
        );
        joined.save(&st.store).unwrap();
        assert_eq!(
            st.store.kv_get_json::<TimeMs>("node/first_v2").unwrap(),
            Some(handed)
        );

        // An account with none yet leaves none saved.
        let older = answer_for(&st, &phone, None);
        let fresh =
            Account::joined(phone.clone(), &older, "phone".into(), older.relay.clone()).unwrap();
        fresh.save(&st.store).unwrap();
        assert_eq!(
            st.store.kv_get_json::<TimeMs>("node/first_v2").unwrap(),
            None
        );
        joined.save(&st.store).unwrap();
        (standalone, handed)
    };
    assert_ne!(standalone, handed);
    drop(f.node);
    let reopened = open_in(f.dir.path(), &f.clock, &f.platform);
    let st = reopened.state().unwrap();
    assert_eq!(st.me(), phone.client_id());
    assert_eq!(st.account.roster.grants.first_v2(), Some(handed));
}
