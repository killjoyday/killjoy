//! Live end-to-end interoperability check between `killjoy-crypto`, `killjoy-sync`
//! and a running Killjoy relay.
//!
//! Usage:
//!   killjoy-interop <relay-url> [signup-token]
//!   killjoy-interop handoff <command> …   (see handoff.rs)
//!
//! Prints each step as it runs and exits non-zero on the first failure.

mod handoff;

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, ensure, Context, Result};
use killjoy_crypto::{
    b64, decode_event, new_account_id, new_event_id, new_ext_stream_id, seal_event, sign_grant,
    sign_payload, unwrap_stream_key, wrap_stream_key, AccountSecret, CryptoError, EncKeyPair,
    GrantSet, Identity, PairingSecret, PersonKey, SignPublicKey,
};
use killjoy_model::{
    AccountId, AddBlockCap, Body, ClientId, ClientKind, Envelope, GrantPayload, PairingRequest,
    PairingResponse, RevocationPayload, RuleCaps, Signer, StreamClass, StreamKeyPayload, StreamOp,
    TimeMs, ALL_STREAMS,
};
use killjoy_sync::{
    FetchEventsParams, RelayClient, RelayErrorCode, SubscribeConfig, SubscribeMessage, SyncError,
};
use serde_json::json;

struct BadSignatureSigner {
    client: ClientId,
}

impl Signer for BadSignatureSigner {
    fn client(&self) -> &ClientId {
        &self.client
    }

    fn sign(&self, _message: &[u8]) -> Vec<u8> {
        vec![0u8; 64]
    }
}

fn now_ms() -> TimeMs {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    TimeMs(i64::try_from(dur.as_millis()).unwrap_or(i64::MAX))
}

async fn step<F, Fut, T>(name: &str, f: F) -> Result<T>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    match f().await {
        Ok(val) => {
            println!("PASS  {name}");
            Ok(val)
        }
        Err(err) => {
            eprintln!("FAIL  {name}: {err:#}");
            Err(err)
        }
    }
}

fn expect_relay_code<T: std::fmt::Debug>(
    result: std::result::Result<T, SyncError>,
    expected: RelayErrorCode,
    context: &str,
) -> Result<()> {
    match result {
        Err(err) if err.relay_code() == Some(expected) => Ok(()),
        Err(err) => bail!("{context}: expected {expected:?}, got {err:?}"),
        Ok(val) => bail!("{context}: expected {expected:?}, got Ok({val:?})"),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_grant(
    account: &AccountId,
    person: &PersonKey,
    issuer: &Identity,
    subject: &Identity,
    kind: ClientKind,
    streams: BTreeMap<String, Vec<StreamOp>>,
    rules: Option<RuleCaps>,
    issue: bool,
    issued_at: TimeMs,
    expires_at: Option<TimeMs>,
) -> String {
    let payload = GrantPayload {
        v: 2,
        account: account.clone(),
        client: subject.client_id().clone(),
        sign_key: subject.sign_key().to_b64(),
        enc_key: subject.enc_key().to_b64(),
        kind,
        person: person.person_id(),
        person_key: Some(person.public_key().to_b64()),
        streams,
        rules,
        issue,
        issued_at,
        expires_at,
        issuer: issuer.client_id().clone(),
    };
    // Always signed by the person too: a root grant needs it, a grant from a
    // root for another person needs it, and any other grant may carry it.
    sign_grant(issuer, &payload, Some(person))
}

/// The rule rights a grant must carry before it may have `issue`.
fn every_rule_right() -> RuleCaps {
    RuleCaps {
        add_block: Some(AddBlockCap {
            max_retire_ms: None,
        }),
        add_allow: true,
        retire: true,
    }
}

fn all_streams_rw() -> BTreeMap<String, Vec<StreamOp>> {
    [(
        ALL_STREAMS.to_owned(),
        vec![StreamOp::Append, StreamOp::Read],
    )]
    .into()
}

fn build_grant_set(
    account: &AccountId,
    roots: &[String],
    grants: &killjoy_sync::GrantsResponse,
) -> Result<GrantSet> {
    let root_keys: Vec<SignPublicKey> = roots
        .iter()
        .map(|k| SignPublicKey::from_b64(k))
        .collect::<std::result::Result<_, _>>()
        .context("parse root signing keys")?;
    let mut set = GrantSet::new(account.clone(), root_keys);
    for g in &grants.grants {
        set.add_grant(&g.grant, g.registered_at)
            .with_context(|| format!("add grant registered at {}", g.registered_at.0))?;
    }
    for r in &grants.revocations {
        set.add_revocation(&r.revocation, r.registered_at)
            .with_context(|| format!("add revocation registered at {}", r.registered_at.0))?;
    }
    Ok(set)
}

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("killjoy-interop failed: {err:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("handoff") {
        return handoff::run(&args[1..]).await;
    }
    if args.is_empty() || args.len() > 2 || args[0] == "-h" || args[0] == "--help" {
        bail!("usage: killjoy-interop <relay-url> [signup-token]");
    }
    let relay_url = args[0].clone();
    let signup_token = args.get(1).cloned();

    println!("killjoy-interop targeting {relay_url}");

    let root = Arc::new(Identity::generate());
    let root_client = RelayClient::new(&relay_url, root.clone())?;
    // A local test relay can select this one synthetic account for either
    // opt-in without changing its default for other clients.
    let account = match std::env::var("KILLJOY_INTEROP_ACCOUNT") {
        Ok(id) => AccountId::parse(id)?,
        Err(_) => new_account_id(),
    };
    let person = PersonKey::generate();
    let account_secret = AccountSecret::generate();

    // 1. Time and clock offset
    let relay_now = step("time: GET /v1/time and clock offset", || async {
        let t = root_client.get_time().await?;
        let offset = root_client.estimate_clock_offset().await?;
        ensure!(
            t.now.0 > 1_700_000_000_000,
            "unexpected relay time: {}",
            t.now.0
        );
        ensure!(
            offset.offset_ms.abs() < 60_000,
            "clock offset too large: {} ms",
            offset.offset_ms
        );
        Ok(offset.relay_now)
    })
    .await?;

    // 2. Account creation (root grant, signup token, conflict, not_found, unauthenticated)
    let root_grant = make_grant(
        &account,
        &person,
        &root,
        &root,
        ClientKind::Device,
        all_streams_rw(),
        Some(RuleCaps {
            add_block: Some(AddBlockCap {
                max_retire_ms: None,
            }),
            add_allow: true,
            retire: true,
        }),
        true,
        relay_now,
        None,
    );

    let account_info = step(
        "account: create with root grant, verify signup token, conflict, not_found, unauthenticated",
        || async {
            if signup_token.is_some() {
                expect_relay_code(
                    root_client
                        .create_account(&account, &root_grant, Some("definitely-wrong-token"))
                        .await,
                    RelayErrorCode::Forbidden,
                    "wrong signup token",
                )?;
            }

            root_client
                .create_account(&account, &root_grant, signup_token.as_deref())
                .await
                .context("create_account")?;

            let fetched = root_client.get_account(&account).await?;
            ensure!(fetched.account == account, "account id mismatch");
            ensure!(
                fetched.roots == vec![root.sign_key().to_b64()],
                "roots mismatch"
            );

            // Duplicate creation -> conflict
            expect_relay_code(
                root_client
                    .create_account(&account, &root_grant, signup_token.as_deref())
                    .await,
                RelayErrorCode::Conflict,
                "duplicate create_account",
            )?;

            // Unknown account -> not_found
            expect_relay_code(
                root_client.get_account(&new_account_id()).await,
                RelayErrorCode::NotFound,
                "unknown account",
            )?;

            // Unknown client -> unauthenticated
            let stranger = RelayClient::new(&relay_url, Arc::new(Identity::generate()))?;
            expect_relay_code(
                stranger.get_account(&account).await,
                RelayErrorCode::Unauthenticated,
                "unregistered client",
            )?;

            // Bad signature -> unauthenticated
            let bad_sig = RelayClient::new(
                &relay_url,
                Arc::new(BadSignatureSigner {
                    client: root.client_id().clone(),
                }),
            )?;
            expect_relay_code(
                bad_sig.get_account(&account).await,
                RelayErrorCode::Unauthenticated,
                "bad request signature",
            )?;

            Ok(fetched)
        },
    )
    .await?;

    // Derive core streams and an ext stream.
    let state_stream = account_secret.stream_id(StreamClass::State, None);
    let rules_stream = account_secret.stream_id(StreamClass::Rules, None);
    let ext_stream = new_ext_stream_id();

    // 3. Device grant issued by root + agent grant with rule caps + non-issuing checks
    let device2 = Arc::new(Identity::generate());
    let device2_client = RelayClient::new(&relay_url, device2.clone())?;
    let agent = Arc::new(Identity::generate());
    let agent_client = RelayClient::new(&relay_url, agent.clone())?;
    let plain_device = Arc::new(Identity::generate());
    let plain_device_client = RelayClient::new(&relay_url, plain_device.clone())?;

    step(
        "grants: register device grant, non-issuing device grant, and agent grant with rule caps",
        || async {
            let now = now_ms();
            let device2_grant = make_grant(
                &account,
                &person,
                &root,
                &device2,
                ClientKind::Device,
                all_streams_rw(),
                Some(every_rule_right()),
                true,
                now,
                None,
            );
            root_client.register_grant(&account, &device2_grant).await?;
            // Idempotent re-registration succeeds.
            root_client.register_grant(&account, &device2_grant).await?;

            // Non-issuing device grant (to test revocation/issuing refusal).
            let plain_grant = make_grant(
                &account,
                &person,
                &root,
                &plain_device,
                ClientKind::Device,
                all_streams_rw(),
                None,
                false,
                now,
                None,
            );
            root_client.register_grant(&account, &plain_grant).await?;

            // Agent grant issued by device2 with rule caps and restricted streams.
            let mut agent_streams = BTreeMap::new();
            agent_streams.insert(
                ext_stream.as_str().to_owned(),
                vec![StreamOp::Append, StreamOp::Read],
            );
            agent_streams.insert(rules_stream.as_str().to_owned(), vec![StreamOp::Read]);
            let agent_rules = RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: Some(3_600_000),
                }),
                add_allow: false,
                retire: false,
            };
            let agent_grant = make_grant(
                &account,
                &person,
                &device2,
                &agent,
                ClientKind::Agent,
                agent_streams,
                Some(agent_rules.clone()),
                false,
                now,
                None,
            );
            device2_client
                .register_grant(&account, &agent_grant)
                .await?;

            // Verify agent can authenticate and its grant (including rule caps) parses into GrantSet.
            let _ = agent_client.get_account(&account).await?;
            let grants_resp = device2_client.get_grants(&account).await?;
            let set = build_grant_set(&account, &account_info.roots, &grants_resp)?;
            let check_at = now_ms().plus(1_000);
            let parsed_agent = set
                .grant_at(agent.client_id(), check_at)
                .ok_or_else(|| anyhow!("agent grant not valid in GrantSet"))?;
            ensure!(parsed_agent.kind == ClientKind::Agent, "wrong agent kind");
            ensure!(
                parsed_agent.rules == Some(agent_rules),
                "agent rule caps did not round-trip"
            );

            // Agent cannot issue a grant.
            let rogue = Identity::generate();
            let rogue_grant = make_grant(
                &account,
                &person,
                &agent,
                &rogue,
                ClientKind::App,
                BTreeMap::new(),
                None,
                false,
                now,
                None,
            );
            expect_relay_code(
                agent_client.register_grant(&account, &rogue_grant).await,
                RelayErrorCode::Forbidden,
                "agent issuing grant",
            )?;

            // Non-issuing device cannot issue a grant.
            let rogue_from_plain = make_grant(
                &account,
                &person,
                &plain_device,
                &rogue,
                ClientKind::App,
                BTreeMap::new(),
                None,
                false,
                now,
                None,
            );
            expect_relay_code(
                plain_device_client
                    .register_grant(&account, &rogue_from_plain)
                    .await,
                RelayErrorCode::Forbidden,
                "non-issuing device issuing grant",
            )?;

            // Malformed grant -> bad_request.
            expect_relay_code(
                root_client.register_grant(&account, "not-a-grant").await,
                RelayErrorCode::BadRequest,
                "malformed grant",
            )?;

            // A grant may only carry `issue` if it is a device grant with every right,
            // so nothing it issues can be wider than itself.
            let narrow = Identity::generate();
            let narrow_issuer = make_grant(
                &account,
                &person,
                &root,
                &narrow,
                ClientKind::Device,
                all_streams_rw(),
                None,
                true,
                now,
                None,
            );
            expect_relay_code(
                root_client.register_grant(&account, &narrow_issuer).await,
                RelayErrorCode::BadRequest,
                "issuing grant without every right",
            )?;

            // Only a root key may issue a grant for another person.
            let other_person = PersonKey::generate();
            let stranger = Identity::generate();
            let other_person_grant = make_grant(
                &account,
                &other_person,
                &device2,
                &stranger,
                ClientKind::Device,
                all_streams_rw(),
                None,
                false,
                now,
                None,
            );
            expect_relay_code(
                device2_client
                    .register_grant(&account, &other_person_grant)
                    .await,
                RelayErrorCode::Forbidden,
                "non-root device issuing for another person",
            )?;
            let mut set = build_grant_set(
                &account,
                &account_info.roots,
                &device2_client.get_grants(&account).await?,
            )?;
            set.add_grant(&other_person_grant, now)?;
            ensure!(
                set.grant_at(stranger.client_id(), now.plus(1_000))
                    .is_none(),
                "GrantSet should refuse a grant for another person from a non-root device"
            );

            Ok(())
        },
    )
    .await?;

    // 4. Expired grant (already expired refused, short-lived stops working after expiry)
    step(
        "grants: expired grant refused and short-lived grant expires",
        || async {
            let now = root_client.get_time().await?.now;
            let already_expired_id = Identity::generate();
            let already_expired = make_grant(
                &account,
                &person,
                &root,
                &already_expired_id,
                ClientKind::App,
                BTreeMap::new(),
                None,
                false,
                now.minus(10_000),
                Some(now.minus(1_000)),
            );
            expect_relay_code(
                root_client.register_grant(&account, &already_expired).await,
                RelayErrorCode::Forbidden,
                "register already-expired grant",
            )?;

            let short_lived = Arc::new(Identity::generate());
            let short_grant = make_grant(
                &account,
                &person,
                &root,
                &short_lived,
                ClientKind::App,
                BTreeMap::new(),
                None,
                false,
                now,
                Some(now.plus(1_200)),
            );
            root_client.register_grant(&account, &short_grant).await?;
            let short_client = RelayClient::new(&relay_url, short_lived)?;
            let _ = short_client.get_account(&account).await?;

            tokio::time::sleep(Duration::from_millis(1_500)).await;
            expect_relay_code(
                short_client.get_account(&account).await,
                RelayErrorCode::Unauthenticated,
                "expired grant after expiry",
            )?;
            Ok(())
        },
    )
    .await?;

    // 5. Grant chain length limit (max 4: root -> device2 -> d3 -> d4 ok, d5 refused)
    step(
        "grants: chain length limit (max 4 allowed, 5 refused)",
        || async {
            let now = now_ms();
            let d3 = Arc::new(Identity::generate());
            let d4 = Arc::new(Identity::generate());
            let d5 = Arc::new(Identity::generate());

            let g3 = make_grant(
                &account,
                &person,
                &device2,
                &d3,
                ClientKind::Device,
                all_streams_rw(),
                Some(every_rule_right()),
                true,
                now,
                None,
            );
            root_client.register_grant(&account, &g3).await?;
            let _ = RelayClient::new(&relay_url, d3.clone())?
                .get_account(&account)
                .await?;

            let g4 = make_grant(
                &account,
                &person,
                &d3,
                &d4,
                ClientKind::Device,
                all_streams_rw(),
                Some(every_rule_right()),
                true,
                now,
                None,
            );
            root_client.register_grant(&account, &g4).await?;
            let _ = RelayClient::new(&relay_url, d4.clone())?
                .get_account(&account)
                .await?;

            let g5 = make_grant(
                &account,
                &person,
                &d4,
                &d5,
                ClientKind::Device,
                all_streams_rw(),
                Some(every_rule_right()),
                true,
                now,
                None,
            );
            expect_relay_code(
                root_client.register_grant(&account, &g5).await,
                RelayErrorCode::Forbidden,
                "chain length 5 grant",
            )?;
            expect_relay_code(
                RelayClient::new(&relay_url, d5)?
                    .get_account(&account)
                    .await,
                RelayErrorCode::Unauthenticated,
                "rejected chain 5 client",
            )?;
            Ok(())
        },
    )
    .await?;

    // 6. Announce stream keys and wrapped keys, fetch as second client & unwrap
    let state_key = EncKeyPair::generate();
    let ext_key = EncKeyPair::generate();

    let (unwrapped_state_key, unwrapped_ext_key) = step(
        "stream keys: announce, list, wrap, fetch as second client and unwrap",
        || async {
            let now = now_ms();
            let state_rec = sign_payload(
                &root,
                &StreamKeyPayload {
                    v: 1,
                    account: account.clone(),
                    stream: state_stream.clone(),
                    epoch: 1,
                    enc_key: state_key.public_key().to_b64(),
                    issued_at: now,
                    issuer: root.client_id().clone(),
                },
            );
            let ext_rec = sign_payload(
                &root,
                &StreamKeyPayload {
                    v: 1,
                    account: account.clone(),
                    stream: ext_stream.clone(),
                    epoch: 1,
                    enc_key: ext_key.public_key().to_b64(),
                    issued_at: now,
                    issuer: root.client_id().clone(),
                },
            );

            // Agent cannot announce a stream key -> forbidden.
            expect_relay_code(
                agent_client
                    .put_stream_key(&account, &ext_stream, 1, &ext_rec)
                    .await,
                RelayErrorCode::Forbidden,
                "agent announcing stream key",
            )?;

            root_client
                .put_stream_key(&account, &state_stream, 1, &state_rec)
                .await?;
            // Idempotent re-announcement succeeds.
            root_client
                .put_stream_key(&account, &state_stream, 1, &state_rec)
                .await?;
            // Conflicting record for same epoch -> conflict.
            let conflicting_rec = sign_payload(
                &root,
                &StreamKeyPayload {
                    v: 1,
                    account: account.clone(),
                    stream: state_stream.clone(),
                    epoch: 1,
                    enc_key: EncKeyPair::generate().public_key().to_b64(),
                    issued_at: now,
                    issuer: root.client_id().clone(),
                },
            );
            expect_relay_code(
                root_client
                    .put_stream_key(&account, &state_stream, 1, &conflicting_rec)
                    .await,
                RelayErrorCode::Conflict,
                "conflicting stream key for same epoch",
            )?;

            root_client
                .put_stream_key(&account, &ext_stream, 1, &ext_rec)
                .await?;

            // Wrap keys to device2 and agent.
            let wrapped_state_d2 = wrap_stream_key(
                &state_key,
                &state_stream,
                1,
                device2.client_id(),
                device2.enc_key(),
            )?;
            let wrapped_ext_d2 = wrap_stream_key(
                &ext_key,
                &ext_stream,
                1,
                device2.client_id(),
                device2.enc_key(),
            )?;
            let wrapped_ext_agent =
                wrap_stream_key(&ext_key, &ext_stream, 1, agent.client_id(), agent.enc_key())?;

            root_client
                .put_wrapped_key(
                    &account,
                    &state_stream,
                    1,
                    device2.client_id(),
                    &wrapped_state_d2,
                )
                .await?;
            root_client
                .put_wrapped_key(
                    &account,
                    &ext_stream,
                    1,
                    device2.client_id(),
                    &wrapped_ext_d2,
                )
                .await?;
            root_client
                .put_wrapped_key(
                    &account,
                    &ext_stream,
                    1,
                    agent.client_id(),
                    &wrapped_ext_agent,
                )
                .await?;

            // Wrapped key errors: unannounced epoch (not_found), oversize (too_large), other client (forbidden), missing (not_found).
            expect_relay_code(
                root_client
                    .put_wrapped_key(
                        &account,
                        &state_stream,
                        99,
                        device2.client_id(),
                        &wrapped_state_d2,
                    )
                    .await,
                RelayErrorCode::NotFound,
                "wrap key for unannounced epoch",
            )?;
            expect_relay_code(
                root_client
                    .put_wrapped_key(
                        &account,
                        &state_stream,
                        1,
                        device2.client_id(),
                        &b64(&vec![0xABu8; 1_500]),
                    )
                    .await,
                RelayErrorCode::TooLarge,
                "oversize wrapped key",
            )?;
            expect_relay_code(
                agent_client
                    .get_wrapped_key(&account, &state_stream, 1, device2.client_id())
                    .await,
                RelayErrorCode::Forbidden,
                "agent fetching device2 wrapped key",
            )?;
            expect_relay_code(
                agent_client
                    .get_wrapped_key(&account, &state_stream, 1, agent.client_id())
                    .await,
                RelayErrorCode::NotFound,
                "missing wrapped key",
            )?;

            // Second client lists streams, verifies signed stream key records, fetches & unwraps.
            let grants_resp = device2_client.get_grants(&account).await?;
            let set = build_grant_set(&account, &account_info.roots, &grants_resp)?;
            let streams = device2_client.list_streams(&account).await?;
            ensure!(streams.streams.len() == 2, "expected 2 announced streams");
            let verify_at = now_ms().plus(1_000);
            for rec in &streams.streams {
                let parsed = set.verify_stream_key(&rec.record, verify_at)?;
                ensure!(parsed.stream == rec.stream && parsed.epoch == rec.epoch);
            }

            // Agent only sees ext_stream in list_streams.
            let agent_streams = agent_client.list_streams(&account).await?;
            ensure!(
                agent_streams.streams.len() == 1 && agent_streams.streams[0].stream == ext_stream,
                "agent should only see ext_stream"
            );

            let fetched_state = device2_client
                .get_wrapped_key(&account, &state_stream, 1, device2.client_id())
                .await?;
            let unwrapped_state =
                unwrap_stream_key(&device2, &fetched_state.wrapped, &state_stream, 1)?;
            ensure!(
                unwrapped_state.public_key() == state_key.public_key(),
                "unwrapped state key public key mismatch"
            );

            let fetched_ext = device2_client
                .get_wrapped_key(&account, &ext_stream, 1, device2.client_id())
                .await?;
            let unwrapped_ext = unwrap_stream_key(&device2, &fetched_ext.wrapped, &ext_stream, 1)?;
            ensure!(
                unwrapped_ext.public_key() == ext_key.public_key(),
                "unwrapped ext key public key mismatch"
            );

            Ok((unwrapped_state, unwrapped_ext))
        },
    )
    .await?;

    // 7. Append sealed events: single, batch, slot replacement, idempotent resend, rejections, oversize batch
    let (e1_id, slot_a_id, slot_b_id, head_after_append) = step(
        "events: append single, batch, slot replacement, idempotent resend, oversize, wrong sender, rejections",
        || async {
            let t = now_ms();
            let make_body = |n: u32| Body {
                kind: "core/heartbeat".into(),
                time: t.plus(i64::from(n)),
                data: json!({ "n": n, "version": "0.1.0" }),
            };

            // Single event.
            let e1 = seal_event(
                &root,
                &state_stream,
                1,
                state_key.public_key(),
                new_event_id(t),
                None,
                &make_body(1),
            )?;
            let r1 = root_client
                .append_events(&account, std::slice::from_ref(&e1))
                .await?;
            ensure!(r1.rejected.is_empty() && r1.accepted.len() == 1);
            ensure!(r1.accepted[0].id == e1.id && r1.accepted[0].seq == 1);

            // Batch of 3 events.
            let batch: Vec<Envelope> = (2..=4)
                .map(|n| {
                    seal_event(
                        &root,
                        &state_stream,
                        1,
                        state_key.public_key(),
                        new_event_id(t.plus(i64::from(n))),
                        None,
                        &make_body(n),
                    )
                })
                .collect::<std::result::Result<_, _>>()?;
            let rb = root_client.append_events(&account, &batch).await?;
            ensure!(rb.rejected.is_empty() && rb.accepted.len() == 3);
            ensure!(rb.accepted.iter().map(|a| a.seq).collect::<Vec<_>>() == vec![2, 3, 4]);

            // Slot replacement: slot_a then slot_b with same logical slot key.
            let slot_a = seal_event(
                &root,
                &state_stream,
                1,
                state_key.public_key(),
                new_event_id(t.plus(5)),
                Some("heartbeat"),
                &make_body(5),
            )?;
            let ra = root_client
                .append_events(&account, std::slice::from_ref(&slot_a))
                .await?;
            ensure!(ra.accepted.len() == 1 && ra.accepted[0].seq == 5);

            let slot_b = seal_event(
                &root,
                &state_stream,
                1,
                state_key.public_key(),
                new_event_id(t.plus(6)),
                Some("heartbeat"),
                &make_body(6),
            )?;
            let rb_slot = root_client
                .append_events(&account, std::slice::from_ref(&slot_b))
                .await?;
            ensure!(rb_slot.accepted.len() == 1 && rb_slot.accepted[0].seq == 6);

            // Idempotent resend of live event e1 and replaced event slot_a.
            let dup = root_client
                .append_events(&account, &[e1.clone(), slot_a.clone()])
                .await?;
            ensure!(dup.rejected.is_empty() && dup.accepted.len() == 2);
            ensure!(
                dup.accepted[0] == r1.accepted[0],
                "idempotent resend of e1 changed seq/received"
            );
            ensure!(
                dup.accepted[1] == ra.accepted[0],
                "idempotent resend of replaced slot_a changed seq/received"
            );

            // Per-event rejections in one batch:
            // - wrong sender (forbidden)
            let wrong_sender = seal_event(
                &device2,
                &state_stream,
                1,
                state_key.public_key(),
                new_event_id(t.plus(7)),
                None,
                &make_body(7),
            )?;
            // - bad signature (forbidden)
            let mut bad_sig = seal_event(
                &root,
                &state_stream,
                1,
                state_key.public_key(),
                new_event_id(t.plus(8)),
                None,
                &make_body(8),
            )?;
            bad_sig.body = b64(b"tampered-ciphertext-bytes");
            // - unannounced epoch (not_found)
            let unannounced = seal_event(
                &root,
                &state_stream,
                99,
                state_key.public_key(),
                new_event_id(t.plus(9)),
                None,
                &make_body(9),
            )?;
            // - oversize envelope > 64 KiB (too_large)
            let oversize_body = Body {
                kind: "core/heartbeat".into(),
                time: t.plus(10),
                data: json!({ "pad": "x".repeat(52_000) }),
            };
            let oversize = seal_event(
                &root,
                &state_stream,
                1,
                state_key.public_key(),
                new_event_id(t.plus(10)),
                None,
                &oversize_body,
            )?;
            // - malformed envelope (bad_request)
            let mut malformed = seal_event(
                &root,
                &state_stream,
                1,
                state_key.public_key(),
                new_event_id(t.plus(11)),
                None,
                &make_body(11),
            )?;
            malformed.sig = "not-valid-sig!".into();
            // - conflicting id in another stream (conflict)
            let conflict_env = seal_event(
                &root,
                &ext_stream,
                1,
                ext_key.public_key(),
                e1.id.clone(),
                None,
                &make_body(12),
            )?;

            let rej_resp = root_client
                .append_events(
                    &account,
                    &[
                        wrong_sender.clone(),
                        bad_sig.clone(),
                        unannounced.clone(),
                        oversize.clone(),
                        malformed.clone(),
                        conflict_env.clone(),
                    ],
                )
                .await?;
            ensure!(rej_resp.accepted.is_empty(), "expected 0 accepted in rejection batch");
            let by_id: BTreeMap<_, _> = rej_resp
                .rejected
                .iter()
                .map(|r| (r.id.clone(), r.code.as_str()))
                .collect();
            ensure!(by_id.get(&wrong_sender.id) == Some(&"forbidden"));
            ensure!(by_id.get(&bad_sig.id) == Some(&"forbidden"));
            ensure!(by_id.get(&unannounced.id) == Some(&"not_found"));
            ensure!(by_id.get(&oversize.id) == Some(&"too_large"));
            ensure!(by_id.get(&malformed.id) == Some(&"bad_request"));
            ensure!(by_id.get(&conflict_env.id) == Some(&"conflict"));

            // Agent cannot append to state_stream (no append grant -> per-event forbidden).
            let agent_forbidden = seal_event(
                &agent,
                &state_stream,
                1,
                state_key.public_key(),
                new_event_id(t.plus(13)),
                None,
                &make_body(13),
            )?;
            let agent_rej = agent_client
                .append_events(&account, std::slice::from_ref(&agent_forbidden))
                .await?;
            ensure!(
                agent_rej.rejected.len() == 1 && agent_rej.rejected[0].code == "forbidden",
                "expected per-event forbidden for agent on state_stream"
            );

            // Agent CAN append to ext_stream (seq 7).
            let agent_ok = seal_event(
                &agent,
                &ext_stream,
                1,
                ext_key.public_key(),
                new_event_id(t.plus(14)),
                None,
                &Body {
                    kind: "app.interop/note".into(),
                    time: t.plus(14),
                    data: json!({ "from": "agent" }),
                },
            )?;
            let agent_acc = agent_client
                .append_events(&account, std::slice::from_ref(&agent_ok))
                .await?;
            ensure!(agent_acc.accepted.len() == 1 && agent_acc.accepted[0].seq == 7);

            // Batch > 256 events -> HTTP 413 too_large.
            let too_many: Vec<Envelope> = vec![e1.clone(); 257];
            expect_relay_code(
                root_client.append_events(&account, &too_many).await,
                RelayErrorCode::TooLarge,
                "append > 256 events",
            )?;

            Ok((e1.id, slot_a.id, slot_b.id, 7u64))
        },
    )
    .await?;

    // 8. Fetch with paging & verify/open every event as second client
    step(
        "events: fetch with paging, verify signatures and decrypt as second client",
        || async {
            let grants_resp = device2_client.get_grants(&account).await?;
            let set = build_grant_set(&account, &account_info.roots, &grants_resp)?;

            let mut after = 0u64;
            let mut pages = 0u32;
            let mut all_events = Vec::new();
            loop {
                let page = device2_client
                    .fetch_events(
                        &account,
                        &FetchEventsParams {
                            after,
                            limit: Some(2),
                            streams: vec![],
                        },
                    )
                    .await?;
                pages += 1;
                ensure!(page.events.len() <= 2, "limit exceeded");
                all_events.extend(page.events);
                after = page.next;
                if !page.more {
                    break;
                }
            }
            ensure!(pages >= 3, "expected at least 3 pages, got {pages}");
            ensure!(
                after == head_after_append,
                "final next {after} != {head_after_append}"
            );
            // 6 live events total: seq 1, 2, 3, 4, 6 (slot_b replaced slot_a at 5), 7 (agent on ext).
            ensure!(
                all_events.len() == 6,
                "expected 6 live events, got {}",
                all_events.len()
            );
            ensure!(all_events[0].id == e1_id);
            ensure!(
                !all_events.iter().any(|e| e.id == slot_a_id),
                "replaced slot_a must not reappear"
            );
            ensure!(
                all_events.iter().any(|e| e.id == slot_b_id),
                "replacement slot_b must be present"
            );

            for env in &all_events {
                let received = env
                    .received
                    .ok_or_else(|| anyhow!("fetched event missing received"))?;
                let _grant = set.verify_event(env, received)?;
                let sender_key = set
                    .sign_key(&env.sender)
                    .ok_or_else(|| anyhow!("missing sender key"))?;
                let stream_key = if env.stream == state_stream {
                    &unwrapped_state_key
                } else {
                    &unwrapped_ext_key
                };
                let decoded = decode_event(env, &sender_key, stream_key)?;
                ensure!(decoded.sender == env.sender);
            }

            // Bad request: limit = 0.
            expect_relay_code(
                device2_client
                    .fetch_events(
                        &account,
                        &FetchEventsParams {
                            after: 0,
                            limit: Some(0),
                            streams: vec![],
                        },
                    )
                    .await,
                RelayErrorCode::BadRequest,
                "fetch_events limit=0",
            )?;

            // Forbidden: agent requesting state_stream.
            expect_relay_code(
                agent_client
                    .fetch_events(
                        &account,
                        &FetchEventsParams {
                            after: 0,
                            limit: Some(10),
                            streams: vec![state_stream.clone()],
                        },
                    )
                    .await,
                RelayErrorCode::Forbidden,
                "agent reading forbidden stream",
            )?;

            Ok(())
        },
    )
    .await?;

    // 9. Subscribe over WebSocket with backlog, live events, ping, and resume
    let (mut live_sub_d2, mut resuming_sub_d2, head_after_ws) = step(
        "subscribe: WebSocket hello, backlog, live event, ping/pong, and resume",
        || async {
            let mut sub = device2_client
                .subscribe(
                    &account,
                    2,
                    SubscribeConfig {
                        ping_interval: Duration::from_millis(250),
                        pong_timeout: Duration::from_millis(500),
                        ..SubscribeConfig::default()
                    },
                )
                .await?;

            // Expect Hello
            let hello = tokio::time::timeout(Duration::from_secs(5), sub.next())
                .await
                .context("timeout waiting for Hello")?
                .ok_or_else(|| anyhow!("subscription ended before Hello"))??;
            match hello {
                SubscribeMessage::Hello { head, .. } => {
                    ensure!(
                        head == head_after_append,
                        "hello head {head} != {head_after_append}"
                    );
                }
                other => bail!("expected Hello, got {other:?}"),
            }

            let mut writer = root_client
                .subscribe(&account, head_after_append, SubscribeConfig::default())
                .await?;
            ensure!(matches!(
                tokio::time::timeout(Duration::from_secs(5), writer.next()).await?,
                Some(Ok(SubscribeMessage::Hello { .. }))
            ));
            ensure!(!root_client.get_grants(&account).await?.grants.is_empty());
            ensure!(!root_client.list_streams(&account).await?.streams.is_empty());

            // Collect backlog (seq > 2 -> seqs 3, 4, 6, 7 = 4 events)
            let mut backlog_seqs = Vec::new();
            while backlog_seqs.len() < 4 {
                let msg = tokio::time::timeout(Duration::from_secs(5), sub.next())
                    .await
                    .context("timeout waiting for backlog")?
                    .ok_or_else(|| anyhow!("subscription ended during backlog"))??;
                if let SubscribeMessage::Events(events) = msg {
                    for env in events {
                        backlog_seqs.push(env.seq.unwrap_or(0));
                    }
                }
            }
            ensure!(
                backlog_seqs == vec![3, 4, 6, 7],
                "unexpected backlog seqs: {backlog_seqs:?}"
            );

            // Wait past two ping intervals so JSON ping/pong cycles run and
            // confirm the relay answers pings within pong_timeout.
            tokio::time::sleep(Duration::from_millis(650)).await;

            // Append a live event and verify delivery over the WebSocket.
            let live_ev = seal_event(
                &root,
                &state_stream,
                1,
                state_key.public_key(),
                new_event_id(now_ms()),
                None,
                &Body {
                    kind: "core/heartbeat".into(),
                    time: now_ms(),
                    data: json!({ "live": 1 }),
                },
            )?;
            let acc = root_client
                .append_events(&account, std::slice::from_ref(&live_ev))
                .await?;
            ensure!(acc.accepted.len() == 1 && acc.accepted[0].seq == 8);
            ensure!(
                root_client
                    .append_events(&account, std::slice::from_ref(&live_ev))
                    .await?
                    == acc
            );
            drop(writer);

            let live_msg = tokio::time::timeout(Duration::from_secs(5), sub.next())
                .await
                .context("timeout waiting for live event")?
                .ok_or_else(|| anyhow!("subscription ended before live event"))??;
            match live_msg {
                SubscribeMessage::Events(events) => {
                    ensure!(events.len() == 1 && events[0].id == live_ev.id);
                    let decoded = decode_event(&events[0], root.sign_key(), &unwrapped_state_key)?;
                    ensure!(decoded.body.data == json!({ "live": 1 }));
                }
                other => bail!("expected live Events, got {other:?}"),
            }

            // Also verify ResumingSubscription catches up and tracks last_seq across resume.
            let mut resuming = device2_client.subscribe_resuming(
                account.clone(),
                6,
                SubscribeConfig {
                    ping_interval: Duration::from_secs(10),
                    initial_backoff: Duration::from_millis(50),
                    max_backoff: Duration::from_millis(200),
                    ..SubscribeConfig::default()
                },
            );
            let mut seen = Vec::new();
            while seen.len() < 2 {
                let msg = tokio::time::timeout(Duration::from_secs(5), resuming.next())
                    .await
                    .context("timeout waiting for resuming sub")?
                    .ok_or_else(|| anyhow!("resuming sub ended early"))??;
                if let SubscribeMessage::Events(events) = msg {
                    seen.extend(events.into_iter().filter_map(|e| e.seq));
                }
            }
            ensure!(seen == vec![7, 8], "resuming sub seqs {seen:?} != [7, 8]");
            ensure!(resuming.last_seq() == 8, "resuming last_seq != 8");

            Ok((sub, resuming, 8u64))
        },
    )
    .await?;

    // 10. Revoke second client: refused on HTTP & WS, open sockets closed, prior child (agent) stays valid
    step(
        "revocation: revoke second client, verify refusal, socket close 4003, and child survival",
        || async {
            // Ensure revocation timestamp is strictly after agent's grant registration.
            tokio::time::sleep(Duration::from_millis(20)).await;
            let revoke_at = root_client.get_time().await?.now;
            // The revocation claims a time an hour ago. The claim must decide nothing:
            // a revocation takes effect when the relay registers it.
            let claimed_at = revoke_at.minus(3_600_000);

            // Non-issuing device cannot revoke device2 -> forbidden.
            let illegal_rev = sign_payload(
                &plain_device,
                &RevocationPayload {
                    v: 1,
                    account: account.clone(),
                    client: device2.client_id().clone(),
                    revoked_at: revoke_at,
                    issuer: plain_device.client_id().clone(),
                },
            );
            expect_relay_code(
                plain_device_client
                    .register_revocation(&account, &illegal_rev)
                    .await,
                RelayErrorCode::Forbidden,
                "non-issuing device revoking",
            )?;

            // Root revokes device2.
            let rev = sign_payload(
                &root,
                &RevocationPayload {
                    v: 1,
                    account: account.clone(),
                    client: device2.client_id().clone(),
                    revoked_at: claimed_at,
                    issuer: root.client_id().clone(),
                },
            );
            root_client.register_revocation(&account, &rev).await?;
            // Idempotent re-registration succeeds.
            root_client.register_revocation(&account, &rev).await?;

            // Open raw Subscription closes with code 4003.
            let close_err = tokio::time::timeout(Duration::from_secs(5), live_sub_d2.next())
                .await
                .context("timeout waiting for WebSocket close on revocation")?
                .ok_or_else(|| anyhow!("socket stream ended without close error"))?
                .err()
                .ok_or_else(|| anyhow!("expected disconnect error after revocation"))?;
            match &close_err {
                SyncError::Relay {
                    code: RelayErrorCode::Forbidden,
                    status: 403,
                    message,
                    ..
                } if message.contains("4003") => {}
                other => bail!("expected Forbidden containing 4003, got {other:?}"),
            }

            // A 4003 is terminal even for a resuming subscription.
            let resume_err = tokio::time::timeout(Duration::from_secs(5), resuming_sub_d2.next())
                .await
                .context("timeout waiting for resuming sub to stop on revocation")?
                .ok_or_else(|| anyhow!("resuming sub ended without error"))?
                .err()
                .ok_or_else(|| anyhow!("resuming subscription retried after revocation"))?;
            ensure!(
                resume_err.relay_code() == Some(RelayErrorCode::Forbidden)
                    && resume_err.to_string().contains("4003"),
                "expected Forbidden from resuming sub, got {resume_err:?}"
            );

            // HTTP and fresh WS upgrade as revoked device2 are refused with Unauthenticated.
            expect_relay_code(
                device2_client.get_account(&account).await,
                RelayErrorCode::Unauthenticated,
                "revoked client HTTP",
            )?;
            expect_relay_code(
                device2_client
                    .subscribe(
                        &account,
                        head_after_ws,
                        SubscribeConfig {
                            ping_interval: Duration::from_secs(10),
                            ..SubscribeConfig::default()
                        },
                    )
                    .await
                    .map(|_| ()),
                RelayErrorCode::Unauthenticated,
                "revoked client WS upgrade",
            )?;

            // Agent (granted by device2 before revocation) remains valid.
            let _ = agent_client.get_account(&account).await?;

            // A new grant issued by revoked device2 is refused.
            let late_app = Identity::generate();
            let late_grant = make_grant(
                &account,
                &person,
                &device2,
                &late_app,
                ClientKind::App,
                BTreeMap::new(),
                None,
                false,
                revoke_at.minus(1_000),
                None,
            );
            expect_relay_code(
                root_client.register_grant(&account, &late_grant).await,
                RelayErrorCode::Forbidden,
                "grant from revoked issuer",
            )?;

            // GrantSet agrees with the relay.
            let grants_resp = root_client.get_grants(&account).await?;
            let set = build_grant_set(&account, &account_info.roots, &grants_resp)?;
            let check_at = root_client.get_time().await?.now;
            ensure!(
                set.grant_at(device2.client_id(), check_at).is_none(),
                "GrantSet should consider device2 revoked"
            );
            ensure!(
                set.grant_at(agent.client_id(), check_at).is_some(),
                "GrantSet should still consider agent valid"
            );
            ensure!(
                set.grant_at(device2.client_id(), revoke_at.minus(1))
                    .is_some(),
                "a backdated revocation must not reach back before it was registered"
            );

            Ok(())
        },
    )
    .await?;

    // 11. Pairing mailbox both ways, including wrong code, conflict, bad_request, too_large, not_found
    step(
        "pairing: mailbox request & response both ways, idempotent put, conflict, wrong code, errors",
        || async {
            let secret = PairingSecret::generate();
            let code = secret.code();
            let id = secret.id();
            let new_device = Identity::generate();

            // Unwritten mailbox -> not_found.
            expect_relay_code(
                root_client.get_pairing_request(&id).await,
                RelayErrorCode::NotFound,
                "unwritten pairing request",
            )?;
            expect_relay_code(
                root_client.get_pairing_response(&id).await,
                RelayErrorCode::NotFound,
                "unwritten pairing response",
            )?;

            // Malformed / too small box -> bad_request; oversize box (> 4 KiB) -> too_large.
            expect_relay_code(
                root_client.put_pairing_request(&id, "AAAA").await,
                RelayErrorCode::BadRequest,
                "too-small pairing box",
            )?;
            expect_relay_code(
                root_client
                    .put_pairing_request(&id, &b64(&vec![0x55u8; 5_000]))
                    .await,
                RelayErrorCode::TooLarge,
                "oversize pairing box",
            )?;

            // New device puts pairing request.
            let req = PairingRequest {
                sign_key: new_device.sign_key().to_b64(),
                enc_key: new_device.enc_key().to_b64(),
                name: "Paired Phone".into(),
                kind: ClientKind::Device,
            };
            let req_box = secret.seal_request(&req);
            root_client.put_pairing_request(&id, &req_box).await?;
            // Idempotent re-put of identical box succeeds.
            root_client.put_pairing_request(&id, &req_box).await?;
            // Different box for same side -> conflict.
            let other_req_box = secret.seal_request(&req); // fresh random nonce
            expect_relay_code(
                root_client.put_pairing_request(&id, &other_req_box).await,
                RelayErrorCode::Conflict,
                "conflicting pairing request box",
            )?;

            // Wrong pairing code: different mailbox id returns not_found, and wrong secret cannot decrypt.
            let wrong_secret = PairingSecret::generate();
            expect_relay_code(
                root_client.get_pairing_request(&wrong_secret.id()).await,
                RelayErrorCode::NotFound,
                "wrong pairing code mailbox",
            )?;
            ensure!(
                wrong_secret.open_request(&req_box) == Err(CryptoError::Decrypt),
                "wrong secret should fail decryption"
            );

            // Existing device parses code, fetches & opens request.
            let parsed_secret = PairingSecret::from_code(&code)?;
            let fetched_req = root_client.get_pairing_request(&parsed_secret.id()).await?;
            let opened_req = parsed_secret.open_request(&fetched_req.data)?;
            ensure!(opened_req == req, "opened pairing request mismatch");

            // Existing device issues grant for new device, registers it, and puts pairing response.
            let paired_grant = make_grant(
                &account,
                &person,
                &root,
                &new_device,
                ClientKind::Device,
                all_streams_rw(),
                Some(every_rule_right()),
                true,
                now_ms(),
                None,
            );
            root_client.register_grant(&account, &paired_grant).await?;

            let resp = PairingResponse {
                relay: relay_url.clone(),
                account: account.clone(),
                person: person.person_id(),
                grant: paired_grant,
                roots: account_info.roots.clone(),
                account_secret: account_secret.to_b64().to_string(),
                ext_stream: None,
                first_v2: None,
            };
            let resp_box = parsed_secret.seal_response(&resp);
            root_client
                .put_pairing_response(&parsed_secret.id(), &resp_box)
                .await?;

            // New device fetches & opens response, and verifies it can authenticate using the account.
            let fetched_resp = root_client.get_pairing_response(&id).await?;
            let opened_resp = secret.open_response(&fetched_resp.data)?;
            ensure!(opened_resp == resp, "opened pairing response mismatch");
            let recovered_secret = AccountSecret::from_b64(&opened_resp.account_secret)?;
            ensure!(
                recovered_secret.stream_id(StreamClass::State, None) == state_stream,
                "recovered account secret derives different state stream id"
            );
            let paired_client = RelayClient::new(&relay_url, Arc::new(new_device))?;
            let _ = paired_client.get_account(&opened_resp.account).await?;

            Ok(())
        },
    )
    .await?;

    println!(
        "\nALL STEPS PASSED (provoked error codes: bad_request, unauthenticated, forbidden, not_found, conflict, too_large; note: rate_limited is not implemented by the relay)"
    );
    Ok(())
}
