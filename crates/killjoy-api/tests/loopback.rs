//! The loopback transport: token, `Host`, `Origin` and `Sec-Fetch-Site`
//! checks, the dashboard's files, and the token and address files.

use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use killjoy_api::loopback;
use killjoy_api::tcp::{serve_tcp, Asset, LoopbackOptions, Token};
use killjoy_api::testing::FakeBackend;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

static ASSETS: &[Asset] = &[
    Asset {
        path: "/index.html",
        body: b"<!doctype html><title>Killjoy</title>",
        content_type: "text/html; charset=utf-8",
    },
    Asset {
        path: "/assets/index-abc123.js",
        body: b"console.log(1)",
        content_type: "text/javascript; charset=utf-8",
    },
];

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("loopback")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

struct Server {
    addr: SocketAddr,
    backend: FakeBackend,
    stop: Option<oneshot::Sender<()>>,
    done: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Server {
    async fn start(name: &str, assets: &'static [Asset]) -> Self {
        let dir = scratch(name);
        let address_file = dir.join(loopback::ADDRESS_FILE);
        let mut options =
            LoopbackOptions::new(Token::new(TOKEN).unwrap()).address_file(address_file.clone());
        options.assets = assets;
        let backend = FakeBackend::new();
        let (stop, stopped) = oneshot::channel::<()>();
        let done = tokio::spawn(serve_tcp(
            "127.0.0.1:0".parse().unwrap(),
            Arc::new(backend.clone()),
            options,
            async move {
                let _ = stopped.await;
            },
        ));
        let mut addr = None;
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(&address_file) {
                addr = Some(text.trim().parse().unwrap());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Self {
            addr: addr.expect("the server writes its address"),
            backend,
            stop: Some(stop),
            done,
        }
    }

    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.addr.port())
    }

    /// Sends a raw request with `Connection: close` and returns the status,
    /// lowercased headers and body.
    async fn send(&self, method: &str, path: &str, headers: &[(&str, String)]) -> Reply {
        let mut stream = tokio::net::TcpStream::connect(self.addr).await.unwrap();
        let mut request = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        let body = if method == "POST" { "{}" } else { "" };
        if method == "POST" {
            request.push_str("Content-Type: application/json\r\nContent-Length: 2\r\n");
        }
        request.push_str("\r\n");
        request.push_str(body);
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|l| l.split(' ').nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            .collect();
        Reply {
            status,
            headers,
            body: body.to_owned(),
        }
    }

    /// A GET with the right Host and, if given, a token.
    async fn get(&self, path: &str, token: Option<&str>) -> Reply {
        let mut headers = vec![("Host", self.host())];
        if let Some(token) = token {
            headers.push(("Authorization", format!("Bearer {token}")));
        }
        self.send("GET", path, &headers).await
    }

    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        self.done.await.unwrap().unwrap();
    }
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

#[tokio::test]
async fn api_requests_need_the_token() {
    let server = Server::start("token", ASSETS).await;
    let none = server.get("/v1/status", None).await;
    assert_eq!(none.status, 401);
    assert!(none.body.contains("killjoy open"), "{}", none.body);
    assert_eq!(server.get("/v1/status", Some("wrong")).await.status, 401);
    let almost = format!("{}0", &TOKEN[..TOKEN.len() - 1]);
    assert_eq!(server.get("/v1/status", Some(&almost)).await.status, 401);

    let ok = server.get("/v1/status", Some(TOKEN)).await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert!(ok.body.contains("\"device\""));
    assert_eq!(ok.header("cache-control"), Some("no-store"));

    let lower = server
        .send(
            "GET",
            "/v1/rules",
            &[
                ("Host", server.host()),
                ("Authorization", format!("bearer {TOKEN}")),
            ],
        )
        .await;
    assert_eq!(lower.status, 200);

    // A token in the query string is not accepted for the API.
    assert_eq!(
        server
            .get(&format!("/v1/status?token={TOKEN}"), None)
            .await
            .status,
        401
    );
    let unknown = server.get("/v1/nothing", Some(TOKEN)).await;
    assert_eq!(unknown.status, 404);
    assert!(unknown.body.contains("not_found"));
    server.stop().await;
}

#[tokio::test]
async fn host_origin_and_fetch_site_are_checked() {
    let server = Server::start("host", ASSETS).await;
    let auth = ("Authorization", format!("Bearer {TOKEN}"));
    let port = server.addr.port();

    // DNS rebinding: the right token can't help a request for another host.
    let rebound = server
        .send(
            "GET",
            "/v1/status",
            &[("Host", format!("evil.example:{port}")), auth.clone()],
        )
        .await;
    assert_eq!(rebound.status, 403);
    let wrong_port = server
        .send("GET", "/", &[("Host", "127.0.0.1:1".into())])
        .await;
    assert_eq!(wrong_port.status, 403);
    let no_host = server.send("GET", "/", &[]).await;
    assert!(no_host.status == 403 || no_host.status == 400);
    let localhost = server
        .send(
            "GET",
            "/v1/status",
            &[("Host", format!("localhost:{port}")), auth.clone()],
        )
        .await;
    assert_eq!(localhost.status, 200);

    let foreign = server
        .send(
            "POST",
            "/v1/attestations",
            &[
                ("Host", server.host()),
                ("Origin", "http://evil.example".into()),
                auth.clone(),
            ],
        )
        .await;
    assert_eq!(foreign.status, 403);
    let own = server
        .send(
            "GET",
            "/v1/status",
            &[
                ("Host", server.host()),
                ("Origin", format!("http://127.0.0.1:{port}")),
                ("Sec-Fetch-Site", "same-origin".into()),
                auth.clone(),
            ],
        )
        .await;
    assert_eq!(own.status, 200);
    assert!(own.header("access-control-allow-origin").is_none());

    let cross_site = server
        .send(
            "GET",
            "/v1/status",
            &[
                ("Host", server.host()),
                ("Sec-Fetch-Site", "cross-site".into()),
                auth,
            ],
        )
        .await;
    assert_eq!(cross_site.status, 403);
    server.stop().await;
}

#[tokio::test]
async fn serves_the_dashboard_with_types_caching_and_policy() {
    let server = Server::start("static", ASSETS).await;
    let index = server.get("/", None).await;
    assert_eq!(index.status, 200);
    assert_eq!(
        index.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(index.header("cache-control"), Some("no-cache"));
    let csp = index.header("content-security-policy").unwrap();
    assert!(csp.contains("default-src 'none'"));
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(!csp.contains("http"), "no external origins: {csp}");
    assert_eq!(index.header("x-content-type-options"), Some("nosniff"));
    assert!(index.body.contains("<title>Killjoy</title>"));

    // The page URL may carry the token once; the page itself is public.
    let with_token = server.get(&format!("/?token={TOKEN}"), None).await;
    assert_eq!(with_token.status, 200);

    let script = server.get("/assets/index-abc123.js", None).await;
    assert_eq!(script.status, 200);
    assert_eq!(
        script.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        script.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(server.get("/assets/missing.js", None).await.status, 404);
    assert_eq!(server.get("/../../etc/passwd", None).await.status, 404);
    let post = server.send("POST", "/", &[("Host", server.host())]).await;
    assert_eq!(post.status, 405);
    server.stop().await;
}

#[tokio::test]
async fn says_how_to_build_when_the_dashboard_is_missing() {
    let server = Server::start("unbuilt", &[]).await;
    let index = server.get("/", None).await;
    assert_eq!(index.status, 503);
    assert!(index.body.contains("pnpm build"));
    // The API still works.
    assert_eq!(server.get("/v1/status", Some(TOKEN)).await.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn watch_streams_over_loopback_with_the_token() {
    let dir = scratch("watch");
    let address_file = dir.join(loopback::ADDRESS_FILE);
    let backend = FakeBackend::new();
    let (stop, stopped) = oneshot::channel::<()>();
    let done = tokio::spawn(serve_tcp(
        "127.0.0.1:0".parse().unwrap(),
        Arc::new(backend.clone()),
        LoopbackOptions::new(Token::new(TOKEN).unwrap()).address_file(address_file.clone()),
        async move {
            let _ = stopped.await;
        },
    ));
    let mut addr = None;
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&address_file) {
            addr = Some(text.trim().parse::<SocketAddr>().unwrap());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let addr = addr.unwrap();
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET /v1/watch HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {TOKEN}\r\n\r\n",
        addr.port()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut seen = String::new();
    let mut buffer = [0u8; 4096];
    // Wait for the headers, then cause a message.
    while !seen.contains("\r\n\r\n") {
        let n = stream.read(&mut buffer).await.unwrap();
        seen.push_str(&String::from_utf8_lossy(&buffer[..n]));
    }
    assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
    assert!(seen.contains("text/event-stream"));
    backend.notify(killjoy_api::WatchMessage::Rules);
    while !seen.contains("event: rules") {
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut buffer))
            .await
            .expect("a message arrives")
            .unwrap();
        seen.push_str(&String::from_utf8_lossy(&buffer[..n]));
    }
    let _ = stop.send(());
    tokio::time::timeout(std::time::Duration::from_secs(5), done)
        .await
        .expect("shutdown ends open watches")
        .unwrap()
        .unwrap();
    assert!(
        !address_file.exists(),
        "the address file is removed on shutdown"
    );
}

#[tokio::test]
async fn refuses_addresses_other_than_127_0_0_1() {
    for addr in ["0.0.0.0:0", "192.168.1.1:0"] {
        let result = serve_tcp(
            addr.parse().unwrap(),
            Arc::new(FakeBackend::new()),
            LoopbackOptions::new(Token::new(TOKEN).unwrap()),
            async {},
        )
        .await;
        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput,
            "{addr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn token_file_is_private_stable_and_replaced_when_exposed() {
    let dir = scratch("token-file");
    let socket = dir.join("killjoy.sock");
    let path = loopback::token_path(&socket);
    assert_eq!(path, dir.join(loopback::TOKEN_FILE));

    let first = Token::load_or_create(&path).unwrap();
    assert_eq!(first.as_str().len(), 64);
    let meta = std::fs::metadata(&path).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(Token::load_or_create(&path).unwrap(), first);
    assert_eq!(format!("{first:?}"), "Token(…)");

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let replaced = Token::load_or_create(&path).unwrap();
    assert_ne!(replaced, first);
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    std::fs::write(&path, "short").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_ne!(Token::load_or_create(&path).unwrap().as_str(), "short");

    assert!(Token::new("too short").is_none());
    assert!(Token::new("x".repeat(40) + " ").is_none());
}

#[test]
fn token_file_is_stable_and_replaces_malformed() {
    let dir = scratch("token-file-portable");
    let path = loopback::token_path(&dir.join("killjoy.sock"));

    let first = Token::load_or_create(&path).unwrap();
    assert_eq!(first.as_str().len(), 64);
    assert_eq!(Token::load_or_create(&path).unwrap(), first);
    assert_eq!(format!("{first:?}"), "Token(…)");

    std::fs::write(&path, "short").unwrap();
    let replaced = Token::load_or_create(&path).unwrap();
    assert_ne!(replaced.as_str(), "short");
    assert_eq!(replaced.as_str().len(), 64);
    assert_eq!(Token::load_or_create(&path).unwrap(), replaced);

    assert!(Token::new("too short").is_none());
    assert!(Token::new("x".repeat(40) + " ").is_none());
}

#[test]
fn dashboard_url_reads_both_files() {
    let dir = scratch("url");
    let socket = dir.join("killjoy.sock");
    assert_eq!(
        loopback::dashboard_url(&socket).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(loopback::address_path(&socket), "127.0.0.1:47310").unwrap();
    std::fs::write(loopback::token_path(&socket), format!("{TOKEN}\n")).unwrap();
    assert_eq!(
        loopback::dashboard_url(&socket).unwrap(),
        format!("http://127.0.0.1:47310/?token={TOKEN}")
    );
}

#[tokio::test]
async fn account_return_completes_same_device_link_without_bearer_and_never_echoes_code() {
    use killjoy_api::{AccountLinkState, Backend, StartAccountLink};
    use killjoy_model::LinkPurpose;

    let server = Server::start("account-return", ASSETS).await;
    let started = server
        .backend
        .start_account_link(StartAccountLink {
            purpose: LinkPurpose::Join,
            accounts_url: None,
            device_name: "laptop".into(),
            return_to: Some(format!("http://{}/account/return", server.host())),
        })
        .await
        .unwrap();
    assert_eq!(started.check_code, None);

    // Cross-site top-level navigation from accounts.killjoy.day has no bearer token.
    let secret = "SECRET_ONE_TIME_CODE_XYZ";
    let res = server
        .send(
            "GET",
            &format!("/account/return?link={}&code={secret}", started.id),
            &[
                ("Host", server.host()),
                ("Sec-Fetch-Site", "cross-site".into()),
            ],
        )
        .await;
    assert_eq!(res.status, 200);
    assert!(res.body.contains("Signed in"));
    assert!(!res.body.contains(secret));
    assert_eq!(res.header("cache-control"), Some("no-store"));

    assert!(matches!(
        server.backend.account_link().await.unwrap(),
        AccountLinkState::Done { .. }
    ));

    // Replaying or calling with no waiting link returns 400.
    let replay = server
        .send(
            "GET",
            &format!("/account/return?link={}&code={secret}", started.id),
            &[("Host", server.host())],
        )
        .await;
    assert_eq!(replay.status, 400);
    assert!(!replay.body.contains(secret));
    server.stop().await;
}
