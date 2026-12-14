//! Roundtrip tests for the browser extension local API endpoints
//! (`POST /v1/browser/observation`, `/v1/browser/decide` and `/v1/browser/heartbeat`).

#![cfg(unix)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use killjoy_api::client::{Client, ClientError};
use killjoy_api::server::serve_unix;
use killjoy_api::testing::{FakeBackend, PERSON};
use killjoy_api::*;
use killjoy_model::{Action, Matcher, PersonId, Rule, RuleId, RuleKind, Target, TimeMs};
use tokio::sync::oneshot;

fn short_dir() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    std::env::temp_dir().join(format!(
        "mapi-br-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

struct Server {
    dir: PathBuf,
    socket: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Server {
    async fn start(backend: FakeBackend) -> Self {
        let dir = short_dir();
        let socket = dir.join("killjoy.sock");
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(serve_unix(socket.clone(), Arc::new(backend), async move {
            let _ = stopped.await;
        }));
        for _ in 0..200 {
            if socket.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Self {
            dir,
            socket,
            stop: Some(stop),
            task,
        }
    }

    fn client(&self) -> Client {
        Client::new(&self.socket)
    }

    async fn stop(mut self) -> std::io::Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let result = (&mut self.task).await.expect("server task panicked");
        let _ = std::fs::remove_dir_all(&self.dir);
        result
    }
}

fn block_rule(id: &str, name: &str, target: Target, action: Vec<Action>) -> Rule {
    Rule {
        id: RuleId::new_unchecked(id),
        kind: RuleKind::Block,
        owner: PersonId::new_unchecked(PERSON),
        subject: PersonId::new_unchecked(PERSON),
        name: name.into(),
        target,
        when: Default::default(),
        unless: None,
        action,
        time: Default::default(),
        on_silence: Default::default(),
        min_version: 1,
        retire: Default::default(),
    }
}

#[tokio::test]
async fn browser_observation_and_heartbeat_roundtrip() {
    let backend = FakeBackend::new();
    let server = Server::start(backend.clone()).await;
    let client = server.client();

    // Add a domain block and a section hide_section rule.
    client
        .add_rule(&NewRule::from_rule(&block_rule(
            "r_bbbbbbbbbbbbbbbbbbbbbbbbbb",
            "No Reddit",
            Target::Any(vec![Matcher::Domain("reddit.com".into())]),
            vec![Action::Block { close: false }],
        )))
        .await
        .unwrap();
    client
        .add_rule(&NewRule::from_rule(&block_rule(
            "r_cccccccccccccccccccccccccc",
            "Hide YouTube Shorts",
            Target::Any(vec![Matcher::Section {
                service: "youtube".into(),
                section: "shorts".into(),
            }]),
            vec![Action::HideSection],
        )))
        .await
        .unwrap();

    // Heartbeat roundtrip.
    let ack = client
        .browser_heartbeat(&BrowserHeartbeat {
            browser: "firefox".into(),
            enabled: true,
            incognito_allowed: false,
            extension_version: Some("0.1.0".into()),
            at: TimeMs(1_700_000_000_000),
        })
        .await
        .unwrap();
    assert!(ack.now.0 > 0);
    assert!(ack.can_decide);
    let old: BrowserHeartbeatAck = serde_json::from_str(r#"{"now":1234}"#).unwrap();
    assert!(!old.can_decide);
    assert_eq!(backend.browser_heartbeats().len(), 1);
    assert_eq!(backend.browser_heartbeats()[0].browser, "firefox");
    assert!(!backend.browser_heartbeats()[0].incognito_allowed);

    // Blocked domain.
    let blocked = client
        .browser_observation(&BrowserObservation {
            browser: "firefox".into(),
            domain: Some("reddit.com".into()),
            section: None,
            title: Some("Reddit".into()),
            at: TimeMs(1_700_000_001_000),
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert!(!blocked.allowed);
    assert_eq!(blocked.activity.service.as_deref(), Some("reddit"));
    assert_eq!(blocked.restrictions.len(), 1);
    assert_eq!(blocked.restrictions[0].name, "No Reddit");

    // YouTube home page: allowed, but shorts is in hidden_sections.
    let yt_home = client
        .browser_observation(&BrowserObservation {
            browser: "firefox".into(),
            domain: Some("youtube.com".into()),
            section: Some("feed".into()),
            title: Some("YouTube".into()),
            at: TimeMs(1_700_000_002_000),
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert!(yt_home.allowed);
    assert_eq!(yt_home.activity.service.as_deref(), Some("youtube"));
    assert_eq!(yt_home.hidden_sections, vec!["shorts".to_string()]);

    // Rechecking the first address leaves the second visit in front.
    let before = backend.browser_observations();
    assert_eq!(client.browser_decide(&before[0]).await.unwrap(), blocked);
    assert_eq!(backend.browser_observations(), before);

    // Scripted override takes precedence.
    backend.set_browser_decision(
        Some("example.com".into()),
        None,
        BrowserDecision {
            allowed: false,
            activity: Activity {
                app: Some("firefox".into()),
                domain: Some("example.com".into()),
                ..Default::default()
            },
            restrictions: vec![BrowserRestriction {
                rule: RuleId::new_unchecked("r_dddddddddddddddddddddddddd"),
                name: "Scripted".into(),
                reason: Some("Focus session".into()),
                action: vec![Action::Block { close: false }],
                ends_at: Some(TimeMs(1_700_003_600_000)),
            }],
            hidden_sections: vec![],
        },
    );
    let scripted = client
        .browser_observation(&BrowserObservation {
            browser: "firefox".into(),
            domain: Some("example.com".into()),
            section: None,
            title: None,
            at: TimeMs(1_700_000_003_000),
            incognito: true,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert!(!scripted.allowed);
    assert_eq!(scripted.restrictions[0].name, "Scripted");
    assert_eq!(
        scripted.restrictions[0].ends_at,
        Some(TimeMs(1_700_003_600_000))
    );

    // Validation rejects empty browser id.
    let err = client
        .browser_observation(&BrowserObservation {
            browser: " ".into(),
            domain: None,
            section: None,
            title: None,
            at: TimeMs(1_700_000_004_000),
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ClientError::Api(ApiError {
            code: ErrorCode::BadRequest,
            ..
        })
    ));

    assert_eq!(backend.browser_observations().len(), 3);
    server.stop().await.unwrap();
}
