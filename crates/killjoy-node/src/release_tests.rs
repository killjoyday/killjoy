//! Giving up a revoked device's missing rules (`docs/protocol.md`, "Giving
//! up a revoked device's missing rules"), on a node with a fake clock
//! through the whole week's wait. Another device's events are put in the
//! store as the relay would deliver them.

use std::sync::Arc;

use killjoy_api::DecideQuery;
use killjoy_crypto::{holds_rules_log, rules_log, sign_payload, Identity, Logged};
use killjoy_model::{
    ClientKind, CoreEvent, Decoded, EventId, GrantPayload, Heartbeat, PrunePayload, Release,
    RevocationPayload, Rule, StreamClass, TimeMs, MODEL_VERSION, RELEASE_DELAY_MS,
};
use killjoy_store::{StoredGrant, StoredRevocation};
use killjoy_sync::RegisteredPrune;

use super::*;
use crate::account::{device_rule_caps, device_streams};
use crate::clock::{Clock, FakeClock};
use crate::testing::FakePlatform;

const YOUTUBE: &str = "com.google.android.youtube";
const GAME: &str = "org.example.game";
const NOTES: &str = "org.example.notes";
/// 2026-12-01T10:00:00Z.
const START: TimeMs = TimeMs(1_796_119_200_000);
const MINUTE: i64 = 60_000;
/// When the lost device is revoked.
const REVOKED: TimeMs = TimeMs(START.0 + 10 * MINUTE);

struct Fixture {
    dir: tempfile::TempDir,
    clock: FakeClock,
    platform: Arc<FakePlatform>,
    node: Node,
    /// Another device of this device's person, which will be lost.
    other: Identity,
    next_seq: u64,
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
    let f = Fixture {
        dir,
        clock,
        platform,
        node,
        other: Identity::generate(),
        next_seq: 1000,
    };
    f.admit(&f.other);
    f
}

fn decide(app: &str) -> DecideQuery {
    DecideQuery {
        app: Some(app.into()),
        domain: None,
    }
}

fn logged(events: &[&Decoded]) -> Vec<Logged> {
    events
        .iter()
        .map(|e| (e.id.clone(), e.received.unwrap()))
        .collect()
}

impl Fixture {
    /// Registers a device grant for `device`, for this device's person.
    fn admit(&self, device: &Identity) {
        let mut st = self.node.state().unwrap();
        let grant = sign_payload(
            &st.account.identity,
            &GrantPayload {
                v: killjoy_model::GRANT_VERSION,
                account: st.account.id.clone(),
                client: device.client_id().clone(),
                sign_key: device.sign_key().to_b64(),
                enc_key: device.enc_key().to_b64(),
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
        // Stored as well, for a node opened again on the same store.
        st.store.put_grant(&grant, START).unwrap();
        st.account
            .add_grants(&[StoredGrant {
                grant,
                registered_at: START,
            }])
            .unwrap();
        st.refresh_facts();
    }

    /// Revokes the lost device as the relay registered it at [`REVOKED`].
    fn revoke(&self) {
        let mut st = self.node.state().unwrap();
        let revocation = sign_payload(
            &st.account.identity,
            &RevocationPayload {
                v: 1,
                account: st.account.id.clone(),
                client: self.other.client_id().clone(),
                revoked_at: REVOKED,
                issuer: st.me().clone(),
            },
        );
        st.store.put_revocation(&revocation, REVOKED).unwrap();
        st.account
            .add_revocations(&[StoredRevocation {
                revocation,
                registered_at: REVOKED,
            }])
            .unwrap();
        st.refresh_facts();
    }

    /// An event from `sender` as the relay delivers it, not yet stored.
    fn event(
        &mut self,
        sender: &Identity,
        class: StreamClass,
        received: TimeMs,
        body: CoreEvent,
    ) -> Decoded {
        self.next_seq += 1;
        let stream = self.node.state().unwrap().account.stream(class, None);
        Decoded {
            id: EventId::new_unchecked(format!("01JRE{:021}", self.next_seq)),
            stream,
            sender: sender.client_id().clone(),
            seq: Some(self.next_seq),
            received: Some(received),
            body: body.to_body(received),
        }
    }

    fn deliver(&self, event: &Decoded) {
        let mut st = self.node.state().unwrap();
        st.store.put_event(event, None).unwrap();
        st.after_store(event, false);
    }

    /// A block on `app` sent by the lost device.
    fn block(&mut self, app: &str, n: u8, received: TimeMs) -> Decoded {
        let person = self.node.state().unwrap().account.person.clone();
        let rule: Rule = serde_json::from_value(serde_json::json!({
            "id": format!("r_aaaaaaaaaaaaaaaaaaaaaaaaa{}", char::from(b'a' + n)),
            "kind": "block",
            "owner": person,
            "subject": person,
            "target": { "any": [{ "app": app }] },
            "action": [{ "do": "block", "close": false }],
        }))
        .unwrap();
        let other = self.other.clone();
        self.event(&other, StreamClass::Rules, received, CoreEvent::Rule(rule))
    }

    /// The lost device's heartbeat, counting `events` in its rules log.
    fn heartbeat(&mut self, events: &[&Decoded], received: TimeMs) {
        let other = self.other.clone();
        let beat = self.event(
            &other,
            StreamClass::State,
            received,
            CoreEvent::Heartbeat(Heartbeat {
                wants_keys: Vec::new(),
                version: MODEL_VERSION,
                clock: received,
                platform: "test".into(),
                rules: Some(rules_log(&logged(events))),
            }),
        );
        self.deliver(&beat);
    }

    /// A release of the lost device sent by `sender`, naming `events`.
    fn release_from(
        &mut self,
        sender: &Identity,
        events: &[&Decoded],
        received: TimeMs,
    ) -> Decoded {
        let client = self.other.client_id().clone();
        self.event(
            sender,
            StreamClass::Rules,
            received,
            CoreEvent::Release(Release {
                client,
                rules: rules_log(&logged(events)),
            }),
        )
    }

    fn missing(&self) -> bool {
        let st = self.node.state().unwrap();
        st.facts.rules_missing.contains(self.other.client_id())
    }

    async fn allowed(&self, app: &str) -> bool {
        self.node.decide(decide(app)).await.expect("decide").allowed
    }

    /// Moves the clock to `at` and lets the node catch up.
    async fn at(&self, at: TimeMs) {
        let jump = at.since(self.clock.now());
        assert!(jump >= 0);
        self.clock.advance(jump);
        self.node.tick().await.expect("tick");
    }

    /// The lost device sent blocks on YouTube and on the game, and a
    /// heartbeat counting both; only the YouTube block reached this device.
    /// So this device blocks everything. Returns the two blocks.
    async fn lose_the_game_block(&mut self) -> (Decoded, Decoded) {
        let youtube = self.block(YOUTUBE, 1, START.plus(MINUTE));
        let game = self.block(GAME, 2, START.plus(2 * MINUTE));
        self.deliver(&youtube);
        self.heartbeat(&[&youtube, &game], START.plus(3 * MINUTE));
        assert!(self.missing());
        self.at(START.plus(5 * MINUTE)).await;
        assert!(!self.allowed(NOTES).await, "everything is blocked");
        (youtube, game)
    }
}

/// Question 6 of `docs/security.md` (second review, question A): a person
/// who wants out of a block can revoke their own second device and give up
/// its missing rules. With an honest relay that sheds nothing that reached
/// the relay, and costs a week of everything blocked.
#[tokio::test]
async fn a_release_lifts_the_block_after_a_week_and_sheds_nothing_the_relay_had() {
    let mut f = fixture();
    let (_, game) = f.lose_the_game_block().await;
    f.at(START.plus(20 * MINUTE)).await;
    f.revoke();
    assert!(f.missing(), "revoking lifts nothing");
    assert!(!f.allowed(NOTES).await);

    let started = f
        .node
        .release_device(f.other.client_id().clone())
        .await
        .unwrap();
    assert_eq!(started.revoked_at, REVOKED);
    let at = started.at.expect("stamped at once");
    assert_eq!(at, START.plus(20 * MINUTE).plus(RELEASE_DELAY_MS));

    // It names exactly what this device holds: the YouTube block.
    {
        let st = f.node.state().unwrap();
        let stored = st.store.get_event(&started.event).unwrap().unwrap();
        let Ok(Some(CoreEvent::Release(release))) = CoreEvent::from_body(&stored.body) else {
            panic!("a release");
        };
        assert_eq!(&release.client, f.other.client_id());
        assert_eq!(release.rules.count, 1);
    }

    // The device shows why everything is blocked and when that ends.
    let view = f.node.releases().await.unwrap();
    assert_eq!(view.missing.len(), 1);
    let missing = &view.missing[0];
    assert!(missing.revoked && missing.blocking && !missing.pruned);
    assert_eq!(missing.released_at, Some(at));
    assert_eq!(view.releases.len(), 1);
    assert!(view.releases[0].counts_here && view.releases[0].can_cancel);
    assert_eq!(view.releases[0].at, Some(at));

    // Through the whole week, ticking each hour, everything stays blocked.
    let mut now = f.clock.now();
    while now.plus(TimeMs::HOUR) < at {
        now = now.plus(TimeMs::HOUR);
        f.at(now).await;
        assert!(!f.allowed(NOTES).await, "blocked at {now:?}, before {at:?}");
    }
    f.at(at.minus(1)).await;
    assert!(
        !f.allowed(NOTES).await,
        "a millisecond before the week is up"
    );

    f.at(at).await;
    assert!(f.allowed(NOTES).await, "the block on everything lifts");
    assert!(
        !f.allowed(YOUTUBE).await,
        "the lost device's block this device holds still counts"
    );
    let view = f.node.releases().await.unwrap();
    assert!(!view.missing[0].blocking);
    assert!(!view.releases[0].can_cancel);

    // Question 4: a device that was off through the wait reaches the same
    // state from what it holds when it starts again.
    let reopened = open_in(f.dir.path(), &f.clock, &f.platform);
    assert!(reopened.decide(decide(NOTES)).await.unwrap().allowed);
    assert!(!reopened.decide(decide(YOUTUBE)).await.unwrap().allowed);
    f.node = reopened;

    // The lost device's events still apply when they arrive late.
    assert!(f.allowed(GAME).await);
    f.deliver(&game);
    assert!(!f.allowed(GAME).await, "the late block counts");
    assert!(f.allowed(NOTES).await);
}

#[tokio::test]
async fn cancelling_during_the_wait_keeps_everything_blocked() {
    let mut f = fixture();
    f.lose_the_game_block().await;
    f.at(START.plus(20 * MINUTE)).await;
    f.revoke();
    let started = f
        .node
        .release_device(f.other.client_id().clone())
        .await
        .unwrap();
    let at = started.at.unwrap();
    f.at(at.minus(TimeMs::DAY)).await;
    f.node.cancel_release(started.event.clone()).await.unwrap();
    let view = f.node.releases().await.unwrap();
    assert!(view.releases[0].cancelled);
    assert!(!view.releases[0].can_cancel);
    assert_eq!(view.missing[0].released_at, None);

    f.at(at.plus(TimeMs::DAY)).await;
    assert!(!f.allowed(NOTES).await, "a cancelled release lifts nothing");

    // Another release starts the week again; once it has taken effect it
    // can't be cancelled.
    let again = f
        .node
        .release_device(f.other.client_id().clone())
        .await
        .unwrap();
    let at = again.at.unwrap();
    assert_eq!(at, f.clock.now().plus(RELEASE_DELAY_MS));
    f.at(at).await;
    assert!(f.allowed(NOTES).await);
    assert!(matches!(
        f.node.cancel_release(again.event).await,
        Err(NodeError::Conflict(_))
    ));
}

/// Question 1: a release names the prefix of the lost device's log its
/// signer held. A device that holds less doesn't apply it until it holds
/// that much; it never takes away an event a device holds.
#[tokio::test]
async fn a_release_counts_only_on_a_device_that_holds_what_it_names() {
    let mut f = fixture();
    let third = Identity::generate();
    f.admit(&third);
    let youtube = f.block(YOUTUBE, 1, START.plus(MINUTE));
    let game = f.block(GAME, 2, START.plus(2 * MINUTE));
    let phantom = f.block(NOTES, 3, START.plus(3 * MINUTE));
    f.deliver(&youtube);
    f.heartbeat(&[&youtube, &game, &phantom], START.plus(4 * MINUTE));
    f.at(START.plus(20 * MINUTE)).await;
    f.revoke();

    // Another device of this person held the first two and names them.
    let release = f.release_from(&third, &[&youtube, &game], START.plus(20 * MINUTE));
    f.deliver(&release);
    f.at(START.plus(20 * MINUTE).plus(RELEASE_DELAY_MS)).await;
    assert!(
        !f.allowed(NOTES).await,
        "this device doesn't hold what the release names"
    );
    let view = f.node.releases().await.unwrap();
    assert!(!view.releases[0].counts_here);
    assert!(view.missing[0].blocking);

    // Once the event the relay held back arrives, it does, and that event
    // counts as any other.
    f.deliver(&game);
    assert!(f.missing(), "the third block is still missing");
    assert!(f.allowed(NOTES).await);
    assert!(!f.allowed(GAME).await);
    assert!(!f.allowed(YOUTUBE).await);
}

/// Question 1 again: a release that names less than this device holds,
/// such as an old one a relay replays, drops nothing this device holds.
#[tokio::test]
async fn a_release_naming_less_than_this_device_holds_drops_nothing() {
    let mut f = fixture();
    let third = Identity::generate();
    f.admit(&third);
    let youtube = f.block(YOUTUBE, 1, START.plus(MINUTE));
    let game = f.block(GAME, 2, START.plus(2 * MINUTE));
    let phantom = f.block(NOTES, 3, START.plus(3 * MINUTE));
    f.deliver(&youtube);
    f.deliver(&game);
    f.heartbeat(&[&youtube, &game, &phantom], START.plus(4 * MINUTE));
    assert!(f.missing());
    f.at(START.plus(20 * MINUTE)).await;
    f.revoke();

    let release = f.release_from(&third, &[&youtube], START.plus(20 * MINUTE));
    f.deliver(&release);
    f.at(START.plus(20 * MINUTE).plus(RELEASE_DELAY_MS)).await;
    assert!(f.allowed(NOTES).await);
    assert!(
        !f.allowed(GAME).await,
        "the block it held beyond the release's prefix still counts"
    );
}

/// Question 3: a misused prune record (`docs/protocol.md`, "Pruning") is
/// the other way a device ends up missing another's rules for good. A
/// release lifts it too.
#[tokio::test]
async fn a_release_lifts_a_misused_prune() {
    let f = fixture();
    {
        let mut st = f.node.state().unwrap();
        let rules = st.account.stream(StreamClass::Rules, None);
        let record = RegisteredPrune {
            prune: sign_payload(
                &f.other,
                &PrunePayload {
                    v: 1,
                    account: st.account.id.clone(),
                    client: f.other.client_id().clone(),
                    stream: rules,
                    before: 100,
                    issued_at: START.plus(MINUTE),
                    issuer: None,
                },
            ),
            registered_at: START.plus(MINUTE),
        };
        assert!(st.note_prunes(&[record]).unwrap());
        st.refresh_facts();
    }
    assert!(f.missing());
    f.at(START.plus(20 * MINUTE)).await;
    assert!(!f.allowed(NOTES).await);
    f.revoke();
    let started = f
        .node
        .release_device(f.other.client_id().clone())
        .await
        .unwrap();
    assert!(f.node.releases().await.unwrap().missing[0].pruned);
    f.at(started.at.unwrap()).await;
    assert!(f.allowed(NOTES).await);
}

/// Only another device of the account can be given up, and the release
/// goes through revoking it.
#[tokio::test]
async fn only_another_device_can_be_released() {
    let f = fixture();
    let me = f.node.state().unwrap().me().clone();
    assert!(matches!(
        f.node.release_device(me).await,
        Err(NodeError::BadRequest(_))
    ));
    let stranger = Identity::generate();
    assert!(matches!(
        f.node.release_device(stranger.client_id().clone()).await,
        Err(NodeError::NotFound(_))
    ));
    // Not revoked yet, and this node has no relay to revoke it on.
    let error = f
        .node
        .release_device(f.other.client_id().clone())
        .await
        .unwrap_err();
    assert_eq!(error.code(), killjoy_api::ErrorCode::Unavailable);
    // Nothing to cancel.
    assert!(matches!(
        f.node
            .cancel_release(EventId::new_unchecked("01JRE000000000000000000000"))
            .await,
        Err(NodeError::NotFound(_))
    ));
}

/// Question 7: a build from before releases doesn't count `core/release`
/// in a rules log. Once this device has sent one, its heartbeat counts one
/// more event than such a build holds, so that build blocks everything
/// because of this device. It never lifts the lost device either: stricter,
/// never looser. (That an engine ignores an event type it doesn't know is
/// tested in `crates/killjoy-engine/tests/release.rs`.)
#[tokio::test]
async fn an_older_build_holds_less_than_a_releasing_devices_log() {
    let mut f = fixture();
    f.lose_the_game_block().await;
    f.at(START.plus(20 * MINUTE)).await;
    f.revoke();
    f.node
        .release_device(f.other.client_id().clone())
        .await
        .unwrap();
    let st = f.node.state().unwrap();
    let me = st.me().clone();
    let sent = st.rules_sent_by(&me).unwrap();
    let log = rules_log(&sent);
    assert!(holds_rules_log(&sent, &log));
    // What an older build counts of the same events: all but the release.
    let older: Vec<Logged> = sent
        .iter()
        .filter(|(id, _)| {
            st.store
                .get_event(id)
                .unwrap()
                .is_some_and(|e| e.body.kind != "core/release")
        })
        .cloned()
        .collect();
    assert_eq!(older.len() + 1, sent.len());
    assert!(!holds_rules_log(&older, &log));
}
