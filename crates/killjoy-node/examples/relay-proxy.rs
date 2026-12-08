//! The withholding relay proxy from `killjoy-node-e2e`, as a program of its own,
//! for seeing by hand what a device (an emulator's phone, a `killjoyd`) does when
//! the relay leaves something out: missing rules, a withheld or restamped
//! root grant while joining.
//!
//! ```sh
//! cargo run -p killjoy-node --example relay-proxy -- http://127.0.0.1:8787 7000
//! ```
//!
//! It prints the address to give devices as their relay (an Android emulator
//! reaches it at `http://10.0.2.2:<port>`), then listens on 127.0.0.1 at the
//! control port given for one-line HTTP requests:
//!
//! - `GET /hold-events?stream=<stream id>&sender=<client id>`
//! - `GET /hold-grant?client=<client id>`
//! - `GET /restamp?client=<client id>&by_ms=<ms>`
//! - `GET /release`: stop holding anything back
//! - `GET /withheld`: what has been left out so far
//!
//! for example `curl 'http://127.0.0.1:7000/hold-grant?client=c_…'`.

#[path = "../src/bin/killjoy-node-e2e/proxy.rs"]
#[allow(dead_code)]
mod proxy;

use anyhow::{bail, Context, Result};
use killjoy_model::{ClientId, StreamId};
use proxy::{Hold, Proxy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(upstream), Some(control)) = (args.next(), args.next()) else {
        bail!("usage: relay-proxy <relay url> <control port>");
    };
    let proxy = Proxy::start(&upstream).await?;
    let control = TcpListener::bind(("127.0.0.1", control.parse::<u16>()?)).await?;
    println!("relay through the proxy: {}", proxy.url());
    println!("control: http://{}", control.local_addr()?);
    loop {
        let (mut stream, _) = control.accept().await?;
        let mut head = vec![0u8; 4096];
        let n = stream.read(&mut head).await?;
        let line = String::from_utf8_lossy(&head[..n]);
        let target = line.split(' ').nth(1).unwrap_or_default().to_owned();
        let (status, body) = match command(&proxy, &target) {
            Ok(body) => ("200 OK", body),
            Err(error) => ("400 Bad Request", format!("{error:#}")),
        };
        println!("{target} -> {body}");
        let answer = format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}\n",
            body.len() + 1
        );
        stream.write_all(answer.as_bytes()).await?;
    }
}

fn command(proxy: &Proxy, target: &str) -> Result<String> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let param = |name: &str| -> Result<String> {
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
            .with_context(|| format!("no {name}"))
    };
    let client = |name: &str| -> Result<ClientId> {
        ClientId::parse(&param(name)?).map_err(|e| anyhow::anyhow!("{name}: {e}"))
    };
    match path {
        "/hold-events" => {
            let stream =
                StreamId::parse(&param("stream")?).map_err(|e| anyhow::anyhow!("stream: {e}"))?;
            proxy.hold(Hold::Events {
                stream,
                sender: client("sender")?,
            });
        }
        "/hold-grant" => proxy.hold(Hold::Grant {
            client: client("client")?,
        }),
        "/restamp" => proxy.hold(Hold::Restamp {
            client: client("client")?,
            by_ms: param("by_ms")?.parse()?,
        }),
        "/release" => proxy.release(),
        "/withheld" => {}
        _ => bail!("unknown command {path}"),
    }
    Ok(format!("withheld so far: {:?}", proxy.withheld()))
}
