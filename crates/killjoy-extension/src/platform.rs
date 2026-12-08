//! Platform implementation for the Killjoy browser extension running as a device.

use killjoy_model::Capabilities;
use killjoy_platform::{
    observe_signal, BoxFuture, Directive, Enforcer, ObservationStream, Observer, Outcome, Platform,
    PlatformError,
};
use tokio::sync::{mpsc, watch};

/// Honest [`Platform`] for a browser extension acting as its own Killjoy device.
///
/// Observations are fed directly via `Node::observe` by the extension's
/// background script (active tab domain/section/title/audible/video, window
/// focus, and `chrome.idle` active/idle/locked transitions). Enforcement
/// directives for browser-enforceable actions (`block`, `hide_section`,
/// `wait`, `intent`, `inform`) are carried out in-page via `BrowserDecision`;
/// OS-level actions (`lock_out`, `grayscale`, `screen_off`, etc.) are reported
/// honestly as unsupported.
#[derive(Debug, Default)]
pub struct BrowserPlatform;

impl BrowserPlatform {
    pub fn new() -> Self {
        Self
    }
}

impl Observer for BrowserPlatform {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
        Box::pin(async {
            // Observations arrive synchronously via `Node::observe`; keep a
            // quiet open stream so `Node::run` stays alive until `shutdown`.
            let (tx, rx) = mpsc::channel(1);
            let (stop_tx, mut stop_rx) = watch::channel(false);
            killjoy_sync::runtime::spawn(async move {
                let _keep_tx = tx;
                let _ = stop_rx.wait_for(|&stopped| stopped).await;
            });
            Ok(ObservationStream::new(rx, stop_tx))
        })
    }
}

impl Enforcer for BrowserPlatform {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            match directive.action_name() {
                "block" | "hide_section" | "wait" | "intent" | "inform" => {
                    Outcome::enforced_with("browser")
                }
                action => Outcome::unsupported(format!(
                    "browser extension cannot enforce OS-level action `{action}`"
                )),
            }
        })
    }
}

impl Platform for BrowserPlatform {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            platform: "browser".to_owned(),
            observe: vec![
                observe_signal::FOREGROUND.to_owned(),
                observe_signal::SECTION.to_owned(),
                observe_signal::IDLE.to_owned(),
            ],
            enforce: vec![
                "block".to_owned(),
                "hide_section".to_owned(),
                "wait".to_owned(),
                "intent".to_owned(),
                "inform".to_owned(),
            ],
        }
    }
}
