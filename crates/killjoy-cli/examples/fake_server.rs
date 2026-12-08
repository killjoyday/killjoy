//! Demo local API server backed by `FakeBackend` for end-to-end browser
//! extension tests.
//!
//! Usage: `fake_server <socket-path> <state-dump-json-path>`

#![cfg_attr(not(unix), allow(unused_imports, dead_code))]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[cfg(unix)]
use killjoy_api::server::serve_unix;
use killjoy_api::testing::{self, FakeBackend, DEVICE, PERSON};
use killjoy_api::{Backend, NewRule};
use killjoy_model::{Action, Matcher, PersonId, Rule, RuleId, RuleKind, Target, TimeMs, Usage};

#[cfg(unix)]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let socket: PathBuf = args
        .next()
        .expect("usage: fake_server <socket-path> <dump-json-path>")
        .into();
    let dump_path: PathBuf = args
        .next()
        .expect("usage: fake_server <socket-path> <dump-json-path>")
        .into();

    let backend = FakeBackend::new();

    // 1. Domain block on reddit.com.
    backend
        .add_rule(NewRule::from_rule(&Rule {
            id: RuleId::new_unchecked("r_bbbbbbbbbbbbbbbbbbbbbbbbbb"),
            kind: RuleKind::Block,
            owner: PersonId::new_unchecked(PERSON),
            subject: PersonId::new_unchecked(PERSON),
            name: "No Reddit".into(),
            target: Target::Any(vec![Matcher::Domain("reddit.com".into())]),
            when: killjoy_model::Condition::Between {
                from: testing::now(),
                to: testing::now().plus(60 * TimeMs::MINUTE),
            },
            unless: None,
            action: vec![Action::Block { close: false }],
            time: Default::default(),
            on_silence: Default::default(),
            min_version: 1,
            retire: Default::default(),
        }))
        .await?;

    // 2. Section block on youtube/shorts.
    backend
        .add_rule(NewRule::from_rule(&Rule {
            id: RuleId::new_unchecked("r_cccccccccccccccccccccccccc"),
            kind: RuleKind::Block,
            owner: PersonId::new_unchecked(PERSON),
            subject: PersonId::new_unchecked(PERSON),
            name: "Block YouTube Shorts".into(),
            target: Target::Any(vec![Matcher::Section {
                service: "youtube".into(),
                section: "shorts".into(),
            }]),
            when: Default::default(),
            unless: None,
            action: vec![Action::Block { close: false }],
            time: Default::default(),
            on_silence: Default::default(),
            min_version: 1,
            retire: Default::default(),
        }))
        .await?;

    // 3. Hide section on instagram/reels.
    backend
        .add_rule(NewRule::from_rule(&Rule {
            id: RuleId::new_unchecked("r_dddddddddddddddddddddddddd"),
            kind: RuleKind::Block,
            owner: PersonId::new_unchecked(PERSON),
            subject: PersonId::new_unchecked(PERSON),
            name: "Hide Instagram Reels".into(),
            target: Target::Any(vec![Matcher::Section {
                service: "instagram".into(),
                section: "reels".into(),
            }]),
            when: Default::default(),
            unless: None,
            action: vec![Action::HideSection],
            time: Default::default(),
            on_silence: Default::default(),
            min_version: 1,
            retire: Default::default(),
        }))
        .await?;

    // Sample usage today for youtube.com.
    backend.add_usage(
        DEVICE,
        testing::now().plus(-5 * TimeMs::MINUTE),
        Usage {
            seconds: 185,
            app: Some("chromium".into()),
            domain: Some("youtube.com".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            ..Default::default()
        },
    );

    let dump_backend = backend.clone();
    let dump_target = dump_path.clone();
    let dumper = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(100));
        loop {
            interval.tick().await;
            write_dump(&dump_backend, &dump_target);
        }
    });

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop_tx.send(());
    });

    serve_unix(socket, Arc::new(backend.clone()), async move {
        let _ = stop_rx.await;
    })
    .await?;

    dumper.abort();
    write_dump(&backend, &dump_path);
    Ok(())
}

fn write_dump(backend: &FakeBackend, path: &PathBuf) {
    let payload = serde_json::json!({
        "observations": backend.browser_observations(),
        "heartbeats": backend.browser_heartbeats(),
        "calls": backend.calls(),
    });
    if let Ok(text) = serde_json::to_string_pretty(&payload) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("fake_server is a Unix-socket demo server; not built on Windows");
}
