//! Native messaging host (`killjoy native-host`) bridging browser extensions
//! over stdin/stdout length-prefixed JSON to the local Killjoy API socket.

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use futures_util::StreamExt;
use killjoy_api::client::{Client, ClientError};
use killjoy_api::{
    BrowserDecision, BrowserHeartbeat, BrowserObservation, DecideQuery, ErrorCode, NewEvent,
    UsageDetailQuery, WatchMessage, WatchQuery,
};
use killjoy_model::{Matcher, RuleKind, Target, TimeMs};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

/// Maximum incoming frame size accepted from the browser (16 MiB).
const MAX_READ_FRAME: usize = 16 * 1024 * 1024;
/// Maximum outgoing frame size written to the browser (native messaging spec: 1 MiB).
const MAX_WRITE_FRAME: usize = 1024 * 1024;

/// A message sent from the browser extension to `killjoy native-host`.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostRequest {
    Observation {
        #[serde(default)]
        id: Option<u64>,
        #[serde(default)]
        browser: Option<String>,
        #[serde(default)]
        domain: Option<String>,
        #[serde(default)]
        section: Option<String>,
        #[serde(default)]
        title: Option<String>,
        at: TimeMs,
        #[serde(default)]
        incognito: bool,
        #[serde(default)]
        audible: bool,
        #[serde(default)]
        video: bool,
    },
    Decide {
        id: u64,
        domain: Option<String>,
        section: Option<String>,
        at: TimeMs,
    },
    Heartbeat {
        #[serde(default)]
        id: Option<u64>,
        #[serde(default)]
        browser: Option<String>,
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default)]
        incognito_allowed: bool,
        #[serde(default)]
        extension_version: Option<String>,
        at: TimeMs,
    },
    PopupInfo {
        #[serde(default)]
        id: Option<u64>,
        #[serde(default)]
        domain: Option<String>,
        #[serde(default)]
        section: Option<String>,
        day_start: TimeMs,
        now: TimeMs,
    },
    RecordIntent {
        #[serde(default)]
        id: Option<u64>,
        #[serde(default)]
        domain: Option<String>,
        #[serde(default)]
        section: Option<String>,
        intent: String,
        at: TimeMs,
    },
    Ping {
        #[serde(default)]
        id: Option<u64>,
    },
    /// Open the local dashboard's Account screen in the user's browser on the
    /// host side (keeps the loopback token out of the extension).
    OpenAccount {
        #[serde(default)]
        id: Option<u64>,
    },
}

fn default_true() -> bool {
    true
}

/// Summary of one rule shown in the extension popup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PopupRule {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub in_force: bool,
    pub lifted: bool,
    pub actions: Vec<String>,
}

/// A message sent from `killjoy native-host` to the browser extension.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostResponse {
    Decision {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        browser: String,
        decision: BrowserDecision,
    },
    HeartbeatAck {
        #[serde(default)]
        can_decide: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        browser: String,
        now: TimeMs,
    },
    PopupInfo {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        browser: String,
        service_version: String,
        device_name: String,
        today_seconds: u64,
        rules: Vec<PopupRule>,
        /// Whether this machine's account currently has a sign-in attached.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signed_in: Option<bool>,
        /// Dashboard Account screen URL (without any bearer token or keys).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_url: Option<String>,
    },
    AccountOpened {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
    },
    IntentRecorded {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        event: String,
    },
    Pong {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        browser: String,
    },
    Recheck {
        reason: String,
    },
    ServiceConnected {
        browser: String,
    },
    ServiceUnavailable {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        message: String,
    },
    Error {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        message: String,
    },
}

/// Reads one length-prefixed native messaging frame from `reader`.
///
/// Returns `Ok(None)` on clean EOF before the 4-byte length prefix.
pub fn read_frame<R: Read>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    let mut read = 0;
    while read < 4 {
        match reader.read(&mut len_buf[read..])? {
            0 if read == 0 => return Ok(None),
            0 => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated native messaging length header",
                ));
            }
            n => read += n,
        }
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty native messaging frame",
        ));
    }
    if len > MAX_READ_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("native messaging frame too large ({len} bytes)"),
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(Some(payload))
}

/// Writes one length-prefixed native messaging JSON frame to `writer` and flushes.
pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_WRITE_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "outgoing native messaging frame exceeds 1 MiB ({} bytes)",
                payload.len()
            ),
        ));
    }
    let len = u32::try_from(payload.len()).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "outgoing frame length overflow")
    })?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(payload)?;
    writer.flush()
}

/// Runs the native messaging host until stdin closes (EOF).
pub async fn serve(client: Client, browser_override: Option<String>) -> Result<()> {
    let browser = browser_override
        .or_else(|| {
            std::env::var("KILLJOY_BROWSER")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(detect_parent_browser);

    let (out_tx, mut out_rx) = mpsc::channel::<HostResponse>(128);
    let writer_handle = tokio::task::spawn_blocking(move || {
        let stdout = io::stdout();
        let mut lock = stdout.lock();
        while let Some(msg) = out_rx.blocking_recv() {
            let Ok(bytes) = serde_json::to_vec(&msg) else {
                continue;
            };
            if write_frame(&mut lock, &bytes).is_err() {
                break;
            }
        }
    });

    let (in_tx, mut in_rx) = mpsc::channel::<io::Result<Vec<u8>>>(64);
    let _reader_handle = tokio::task::spawn_blocking(move || {
        let stdin = io::stdin();
        let mut lock = stdin.lock();
        loop {
            match read_frame(&mut lock) {
                Ok(Some(frame)) => {
                    if in_tx.blocking_send(Ok(frame)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    let _ = in_tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });

    let watch_task = tokio::spawn(watch_loop(client.clone(), browser.clone(), out_tx.clone()));

    while let Some(item) = in_rx.recv().await {
        let bytes = match item {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = out_tx
                    .send(HostResponse::Error {
                        id: None,
                        message: format!("invalid native messaging frame: {err}"),
                    })
                    .await;
                break;
            }
        };

        let request: HostRequest = match serde_json::from_slice(&bytes) {
            Ok(req) => req,
            Err(err) => {
                let _ = out_tx
                    .send(HostResponse::Error {
                        id: None,
                        message: format!("malformed message JSON: {err}"),
                    })
                    .await;
                continue;
            }
        };

        let response = handle_request(&client, &browser, request).await;
        if out_tx.send(response).await.is_err() {
            break;
        }
    }

    watch_task.abort();
    drop(out_tx);
    let _ = tokio::time::timeout(Duration::from_millis(200), writer_handle).await;
    Ok(())
}

async fn watch_loop(client: Client, browser: String, out_tx: mpsc::Sender<HostResponse>) {
    let mut backoff = Duration::from_millis(500);
    let mut was_connected = false;
    let mut announced_unavailable = false;

    loop {
        match client.watch(&WatchQuery::default()).await {
            Ok(mut stream) => {
                let reconnected = announced_unavailable || was_connected;
                was_connected = true;
                announced_unavailable = false;
                backoff = Duration::from_millis(500);

                if out_tx
                    .send(HostResponse::ServiceConnected {
                        browser: browser.clone(),
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                if reconnected
                    && out_tx
                        .send(HostResponse::Recheck {
                            reason: "reconnected".into(),
                        })
                        .await
                        .is_err()
                {
                    return;
                }

                while let Some(item) = stream.next().await {
                    match item {
                        Ok(WatchMessage::Rules) => {
                            if out_tx
                                .send(HostResponse::Recheck {
                                    reason: "rules".into(),
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        Ok(WatchMessage::Decision { .. }) => {
                            if out_tx
                                .send(HostResponse::Recheck {
                                    reason: "decision".into(),
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        Ok(WatchMessage::Event { .. }) => {}
                        Err(_) => break,
                    }
                }
            }
            Err(err) => {
                if !announced_unavailable {
                    announced_unavailable = true;
                    if out_tx
                        .send(HostResponse::ServiceUnavailable {
                            id: None,
                            message: err.to_string(),
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }

        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(10));
    }
}

async fn handle_request(
    client: &Client,
    default_browser: &str,
    request: HostRequest,
) -> HostResponse {
    match request {
        HostRequest::Observation {
            id,
            browser,
            domain,
            section,
            title,
            at,
            incognito,
            audible,
            video,
        } => {
            let browser = browser
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| default_browser.to_owned());
            let obs = BrowserObservation {
                browser: browser.clone(),
                domain,
                section,
                title,
                at,
                incognito,
                audible,
                video,
            };
            match client.browser_observation(&obs).await {
                Ok(decision) => HostResponse::Decision {
                    id,
                    browser,
                    decision,
                },
                Err(err) => map_client_error(id, err),
            }
        }
        HostRequest::Decide {
            id,
            domain,
            section,
            at,
        } => {
            let obs = BrowserObservation {
                browser: default_browser.to_owned(),
                domain,
                section,
                at,
                title: None,
                incognito: false,
                audible: false,
                video: false,
            };
            match client.browser_decide(&obs).await {
                Ok(decision) => HostResponse::Decision {
                    id: Some(id),
                    browser: obs.browser,
                    decision,
                },
                Err(err) => map_client_error(Some(id), err),
            }
        }
        HostRequest::Heartbeat {
            id,
            browser,
            enabled,
            incognito_allowed,
            extension_version,
            at,
        } => {
            let browser = browser
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| default_browser.to_owned());
            let hb = BrowserHeartbeat {
                browser: browser.clone(),
                enabled,
                incognito_allowed,
                extension_version,
                at,
            };
            match client.browser_heartbeat(&hb).await {
                Ok(ack) => HostResponse::HeartbeatAck {
                    id,
                    browser,
                    now: ack.now,
                    can_decide: ack.can_decide,
                },
                Err(err) => map_client_error(id, err),
            }
        }
        HostRequest::PopupInfo {
            id,
            domain,
            section,
            day_start,
            now,
        } => handle_popup_info(client, default_browser, id, domain, section, day_start, now).await,
        HostRequest::RecordIntent {
            id,
            domain,
            section,
            intent,
            at,
        } => {
            let event = NewEvent {
                kind: "app.browser/intent".into(),
                time: Some(at),
                data: serde_json::json!({
                    "browser": default_browser,
                    "domain": domain,
                    "section": section,
                    "intent": intent,
                }),
            };
            match client.add_event(&event).await {
                Ok(recorded) => HostResponse::IntentRecorded {
                    id,
                    event: recorded.event.to_string(),
                },
                Err(err) => map_client_error(id, err),
            }
        }
        HostRequest::Ping { id } => match client.status().await {
            Ok(_) => HostResponse::Pong {
                id,
                browser: default_browser.to_owned(),
            },
            Err(err) => map_client_error(id, err),
        },
        HostRequest::OpenAccount { id } => {
            match killjoy_api::loopback::dashboard_url(client.socket()) {
                Ok(base) => {
                    let url = format!("{base}#/account");
                    match crate::open::open_url(&url) {
                        Ok(()) => HostResponse::AccountOpened { id },
                        Err(err) => HostResponse::Error {
                            id,
                            message: err.to_string(),
                        },
                    }
                }
                Err(err) => HostResponse::Error {
                    id,
                    message: format!("dashboard is not available: {err}"),
                },
            }
        }
    }
}

async fn handle_popup_info(
    client: &Client,
    browser: &str,
    id: Option<u64>,
    domain: Option<String>,
    section: Option<String>,
    day_start: TimeMs,
    now: TimeMs,
) -> HostResponse {
    let status = match client.status().await {
        Ok(status) => status,
        Err(err) => return map_client_error(id, err),
    };

    let resolved = if let Some(ref dom) = domain {
        client
            .decide(&DecideQuery {
                app: Some(browser.to_owned()),
                domain: Some(dom.clone()),
            })
            .await
            .ok()
            .map(|d| d.activity)
    } else {
        None
    };
    let service = resolved.as_ref().and_then(|a| a.service.clone());
    let category = resolved.as_ref().and_then(|a| a.category.clone());

    let today_seconds = if domain.is_some() && now >= day_start {
        let detail = client
            .usage_detail(&UsageDetailQuery {
                from: day_start,
                to: now,
                ..Default::default()
            })
            .await
            .ok();
        detail
            .map(|d| {
                d.intervals
                    .iter()
                    .filter(|iv| {
                        let dom_match = domain.as_deref().is_some_and(|dom| {
                            iv.usage
                                .domain
                                .as_deref()
                                .is_some_and(|u| u == dom || u.ends_with(&format!(".{dom}")))
                        });
                        let svc_match = service.is_some() && iv.usage.service == service;
                        dom_match || svc_match
                    })
                    .map(|iv| u64::from(iv.usage.seconds))
                    .sum()
            })
            .unwrap_or(0)
    } else {
        0
    };

    let rules = match client.rules().await {
        Ok(list) => list
            .rules
            .into_iter()
            .filter(|r| r.retired.is_none())
            .filter(|r| {
                rule_applies_to_site(
                    &r.rule.target,
                    browser,
                    domain.as_deref(),
                    service.as_deref(),
                    category.as_deref(),
                    section.as_deref(),
                )
            })
            .map(|r| PopupRule {
                id: r.rule.id.to_string(),
                name: if r.rule.name.is_empty() {
                    r.rule.id.to_string()
                } else {
                    r.rule.name
                },
                kind: match r.rule.kind {
                    RuleKind::Block => "block".into(),
                    RuleKind::Allow => "allow".into(),
                },
                in_force: r.in_force,
                lifted: r.lifted,
                actions: r.rule.action.iter().map(|a| a.name().to_owned()).collect(),
            })
            .collect(),
        Err(_) => Vec::new(),
    };

    let signed_in = client
        .account_sign_in_status()
        .await
        .ok()
        .map(|s| s.signed_in);
    let account_url = std::fs::read_to_string(killjoy_api::loopback::address_path(client.socket()))
        .ok()
        .map(|addr| addr.trim().to_owned())
        .filter(|addr| !addr.is_empty())
        .map(|addr| format!("http://{addr}/#/account"));

    HostResponse::PopupInfo {
        id,
        browser: browser.to_owned(),
        service_version: status.version,
        device_name: status.device_name,
        today_seconds,
        rules,
        signed_in,
        account_url,
    }
}

fn rule_applies_to_site(
    target: &Target,
    browser: &str,
    domain: Option<&str>,
    service: Option<&str>,
    category: Option<&str>,
    section: Option<&str>,
) -> bool {
    let matcher_hits = |m: &Matcher| match m {
        Matcher::App(app) => app.eq_ignore_ascii_case(browser),
        Matcher::Domain(d) => domain.is_some_and(|dom| dom == d || dom.ends_with(&format!(".{d}"))),
        Matcher::Service(s) => service == Some(s.as_str()),
        Matcher::Category(c) => {
            category.is_some_and(|have| killjoy_model::category_covers(c, have))
        }
        Matcher::Section {
            service: s,
            section: sec,
        } => service == Some(s.as_str()) && (section.is_none() || section == Some(sec.as_str())),
        _ => false,
    };
    match target {
        Target::Any(matchers) => matchers.iter().any(matcher_hits),
        Target::AllExcept(matchers) => domain.is_some() && !matchers.iter().any(matcher_hits),
    }
}

fn map_client_error(id: Option<u64>, err: ClientError) -> HostResponse {
    match err {
        ClientError::Connect { .. } => HostResponse::ServiceUnavailable {
            id,
            message: err.to_string(),
        },
        ClientError::Api(api) if api.code == ErrorCode::Unavailable => {
            HostResponse::ServiceUnavailable {
                id,
                message: api.message,
            }
        }
        other => HostResponse::Error {
            id,
            message: other.to_string(),
        },
    }
}

/// Detects the browser's app identity from the parent process tree on Linux.
///
/// Walks up `/proc/<pid>` past intermediate shell wrappers (`sh`, `bash`,
/// `dash`, `zsh`) so launching `killjoy native-host` through a wrapper script
/// still identifies the browser that spawned it.
pub fn detect_parent_browser() -> String {
    let mut pid = read_ppid(std::process::id());
    for _ in 0..8 {
        let Some(current) = pid.filter(|&p| p > 1) else {
            break;
        };
        if let Some(raw_name) = read_proc_name(current) {
            if !is_shell_wrapper(&raw_name) {
                return normalize_browser_name(&raw_name);
            }
        }
        pid = read_ppid(current);
    }
    "browser".into()
}

fn read_ppid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_ppid_from_stat(&stat)
}

fn parse_ppid_from_stat(stat: &str) -> Option<u32> {
    // `/proc/<pid>/stat` format: `<pid> (<comm>) <state> <ppid> ...`
    // `<comm>` may contain spaces or parentheses, so locate the last `)`.
    let after_comm = stat.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse::<u32>().ok()
}

fn read_proc_name(pid: u32) -> Option<String> {
    if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
        let full = exe.to_string_lossy();
        let cleaned = full.trim_end_matches(" (deleted)").trim();
        if !cleaned.is_empty() {
            return Some(cleaned.to_owned());
        }
    }
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let trimmed = comm.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn is_shell_wrapper(name: &str) -> bool {
    let base = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    matches!(
        base.to_ascii_lowercase().as_str(),
        "sh" | "bash" | "dash" | "zsh" | "ash" | "fish" | "env"
    )
}

/// Normalizes a browser executable or process name to the canonical app
/// identity listed in `crates/killjoy-catalog/data/catalog.json`.
pub fn normalize_browser_name(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(raw)
        .trim();
    let lower = base.to_ascii_lowercase();
    let full_lower = raw.to_ascii_lowercase();
    if lower.starts_with("firefox") {
        "firefox".into()
    } else if lower == "chrome" && full_lower.contains("chromium") {
        // Chromium installs (including Playwright's Chromium and some distros)
        // often ship their binary named `chrome` inside a `chromium*` directory.
        "chromium".into()
    } else if lower == "chrome" || lower.starts_with("google-chrome") {
        "google-chrome".into()
    } else if lower == "chromium"
        || lower.starts_with("chromium-")
        || lower == "chrome_crashpad"
        || lower == "headless_shell"
    {
        "chromium".into()
    } else if lower == "brave" || lower.starts_with("brave-browser") {
        "brave-browser".into()
    } else if lower.starts_with("librewolf") {
        "librewolf".into()
    } else if lower == "zen" || lower.starts_with("zen-") {
        "zen".into()
    } else if lower == "msedge" || lower.starts_with("microsoft-edge") {
        "microsoft-edge".into()
    } else if base.is_empty() {
        "browser".into()
    } else {
        lower
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Extensions and nodes are updated separately. A report from an
    /// extension that predates `video` reads as no video, and a report from
    /// a newer extension with fields this build doesn't know still reads.
    #[test]
    fn observations_from_older_and_newer_extensions_both_read() {
        let old: HostRequest = serde_json::from_str(
            r#"{"type":"observation","id":1,"domain":"youtube.com","at":5,"incognito":false,"audible":true}"#,
        )
        .unwrap();
        let HostRequest::Observation { audible, video, .. } = old else {
            panic!("an observation")
        };
        assert!(audible && !video);

        let new: HostRequest = serde_json::from_str(
            r#"{"type":"observation","id":2,"domain":"youtube.com","at":5,"incognito":false,"audible":false,"video":true,"later":1}"#,
        )
        .unwrap();
        let HostRequest::Observation { audible, video, .. } = new else {
            panic!("an observation")
        };
        assert!(!audible && video);
    }

    #[test]
    fn frame_roundtrip_and_eof() {
        let mut buf = Vec::new();
        write_frame(&mut buf, br#"{"type":"ping","id":1}"#).unwrap();
        write_frame(&mut buf, br#"{"type":"pong","id":1}"#).unwrap();

        let mut cursor = Cursor::new(buf);
        let first = read_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(first, br#"{"type":"ping","id":1}"#);
        let second = read_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(second, br#"{"type":"pong","id":1}"#);
        assert_eq!(read_frame(&mut cursor).unwrap(), None);
    }

    #[test]
    fn rejects_truncated_and_oversized_frames() {
        let mut truncated_len = Cursor::new(vec![1u8, 2]);
        assert!(read_frame(&mut truncated_len).is_err());

        let mut truncated_body = Cursor::new(vec![10, 0, 0, 0, b'a', b'b']);
        assert!(read_frame(&mut truncated_body).is_err());

        let mut zero_len = Cursor::new(vec![0, 0, 0, 0]);
        assert!(read_frame(&mut zero_len).is_err());

        let huge = ((MAX_READ_FRAME as u32) + 1).to_le_bytes();
        let mut oversized = Cursor::new(huge.to_vec());
        assert!(read_frame(&mut oversized).is_err());
    }

    #[test]
    fn normalizes_known_browser_names() {
        assert_eq!(normalize_browser_name("firefox-bin"), "firefox");
        assert_eq!(
            normalize_browser_name("/usr/lib/firefox/firefox"),
            "firefox"
        );
        assert_eq!(normalize_browser_name("chrome"), "google-chrome");
        assert_eq!(
            normalize_browser_name("google-chrome-stable"),
            "google-chrome"
        );
        assert_eq!(normalize_browser_name("chromium-browser"), "chromium");
        assert_eq!(
            normalize_browser_name(
                "/home/user/.cache/ms-playwright/chromium-1255/chrome-linux64/chrome"
            ),
            "chromium"
        );
        assert_eq!(normalize_browser_name("brave"), "brave-browser");
        assert_eq!(normalize_browser_name("zen-bin"), "zen");
        assert_eq!(normalize_browser_name("librewolf"), "librewolf");
        assert_eq!(normalize_browser_name("msedge"), "microsoft-edge");
        assert_eq!(normalize_browser_name("vivaldi-bin"), "vivaldi-bin");
    }

    #[test]
    fn parses_proc_stat_with_spaces_and_parens() {
        assert_eq!(
            parse_ppid_from_stat("1234 (Web Content (1)) S 5678 1 1"),
            Some(5678)
        );
        assert_eq!(parse_ppid_from_stat("42 (firefox) R 999 42"), Some(999));
    }
}
