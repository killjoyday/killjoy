//! Serves the dashboard over the loopback server with a fortnight of demo
//! data in a `FakeBackend`, so the dashboard can be developed and reviewed
//! without a running service.
//!
//! ```text
//! dashboard-demo [--port 47311] [--token <64 characters>] [--now <ms|rfc3339>]
//! ```
//!
//! It prints the URL to open. Unless `--now` pins the clock, a new interval of
//! activity arrives every fifteen seconds so `/watch` has something to show.
//! Stop it with Ctrl-C.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use killjoy_api::demo;
use killjoy_api::tcp::{serve_tcp, LoopbackOptions, Token};
use killjoy_api::testing::now;
use killjoy_model::TimeMs;

/// The token the dashboard's development server and end-to-end tests use.
const DEMO_TOKEN: &str = "demo-token-not-secret-demo-token-not-secret-0000";

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let mut port = 47_311u16;
    let mut token = DEMO_TOKEN.to_owned();
    let mut pinned_now: Option<TimeMs> = None;
    let mut revoked = false;
    let mut missing_rules = false;
    let mut standalone = false;
    let mut relay_error: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                let value = args
                    .next()
                    .ok_or_else(|| std::io::Error::other("--port takes a number"))?;
                port = value
                    .parse()
                    .map_err(|_| std::io::Error::other("--port takes a number"))?;
            }
            "--token" => {
                token = args
                    .next()
                    .ok_or_else(|| std::io::Error::other("--token takes a value"))?;
            }
            "--now" => {
                let value = args
                    .next()
                    .ok_or_else(|| std::io::Error::other("--now takes a timestamp"))?;
                pinned_now = Some(demo::parse_now(&value).map_err(std::io::Error::other)?);
            }
            "--revoked" => revoked = true,
            "--missing-rules" => missing_rules = true,
            "--standalone" => standalone = true,
            "--relay-error" => {
                relay_error = Some(
                    args.next()
                        .ok_or_else(|| std::io::Error::other("--relay-error takes a message"))?,
                );
            }
            _ => {
                eprintln!(
                    "usage: dashboard-demo [--port N] [--token T] [--now MS|RFC3339] [--revoked] [--missing-rules] [--standalone] [--relay-error MSG]"
                );
                std::process::exit(2);
            }
        }
    }
    let token = Token::new(token)
        .ok_or_else(|| std::io::Error::other("a token is at least 32 letters, digits, - or _"))?;
    let at = pinned_now.unwrap_or_else(now);
    let backend = demo::fortnight(at);
    if pinned_now.is_some() {
        backend.set_now(pinned_now);
    }
    if revoked {
        demo::set_revoked(&backend, at);
    }
    if missing_rules {
        // Pixel 8 says it sent rules that never reached this device, so
        // everything here is blocked.
        backend.set_missing(killjoy_api::testing::OTHER_DEVICE, false);
    }
    if standalone {
        // No account, and Killjoy's clock an hour and a half behind the
        // device's after time switched off.
        backend.set_account(None);
        backend.set_clock_ahead(90 * 60 * 1000);
    }
    if let Some(error) = relay_error {
        backend.set_relay_error(Some(error));
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    println!("http://{addr}/?token={}", token.as_str());

    if pinned_now.is_none() {
        let ticker = backend.clone();
        tokio::spawn(async move {
            let mut step = 0u64;
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                demo::tick(&ticker, now(), step);
                step += 1;
            }
        });
    }
    serve_tcp(
        addr,
        Arc::new(backend),
        LoopbackOptions::new(token),
        async {
            let _ = tokio::signal::ctrl_c().await;
        },
    )
    .await
}
