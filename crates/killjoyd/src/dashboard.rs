//! Serves both local API transports for `killjoyd`: the Unix socket (required)
//! and the loopback HTTP dashboard server (optional and non-fatal if its port
//! is already taken).

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use killjoy_api::{loopback, server, tcp, Backend};
use tokio::sync::watch;

/// Binds the Unix socket, starts the loopback dashboard server when enabled,
/// and serves both until `shutdown` completes or the Unix server exits.
///
/// The Unix socket is bound first so a duplicate instance on the same socket
/// fails immediately without touching the running service's loopback token or
/// address file. If the dashboard port cannot be bound (for example, another
/// process holds it), `killjoyd` logs a warning, removes any stale address file,
/// and continues serving the Unix socket and enforcing rules.
pub async fn serve(
    socket: PathBuf,
    dashboard_port: Option<u16>,
    backend: Arc<dyn Backend>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let unix_listener = server::bind_unix(&socket).await?;

    let (stop_tx, stop_rx) = watch::channel(false);
    let stop_unix = wait_for(stop_rx.clone());
    let stop_tcp = wait_for(stop_rx);

    let address_path = loopback::address_path(&socket);
    let tcp_task = match dashboard_port {
        None => {
            let _ = std::fs::remove_file(&address_path);
            None
        }
        Some(port) => match bind_dashboard(&socket, &address_path, port).await {
            Ok(bound) => {
                tracing::info!(
                    dashboard = %format!("http://{}", bound.local_addr()),
                    "dashboard listening"
                );
                Some(tokio::spawn(bound.serve(backend.clone(), stop_tcp)))
            }
            Err(error) => {
                let _ = std::fs::remove_file(&address_path);
                tracing::warn!(
                    port,
                    "dashboard unavailable on 127.0.0.1:{port}: {error}; \
                     the service will keep running and enforcing \
                     (use --dashboard-port or --no-dashboard to change this)"
                );
                None
            }
        },
    };

    let unix_task = tokio::spawn(server::serve_unix_listener(
        unix_listener,
        socket,
        backend,
        stop_unix,
    ));

    tokio::pin!(unix_task);
    let unix_result = tokio::select! {
        _ = shutdown => {
            let _ = stop_tx.send(true);
            unix_task.await
        }
        result = &mut unix_task => {
            let _ = stop_tx.send(true);
            result
        }
    };

    if let Some(tcp_task) = tcp_task {
        match tokio::time::timeout(Duration::from_secs(5), tcp_task).await {
            Ok(Ok(Err(error))) => tracing::warn!("dashboard server stopped with an error: {error}"),
            Ok(Err(error)) => tracing::warn!("dashboard server task panicked: {error}"),
            Err(_) => tracing::warn!("dashboard server took too long to stop"),
            Ok(Ok(Ok(()))) => {}
        }
    }

    match unix_result {
        Ok(result) => result,
        Err(error) => Err(io::Error::other(error)),
    }
}

async fn bind_dashboard(
    socket: &Path,
    address_path: &Path,
    port: u16,
) -> io::Result<tcp::LoopbackServer> {
    let token = tcp::Token::load_or_create(&loopback::token_path(socket))?;
    let options = tcp::LoopbackOptions::new(token).address_file(address_path);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    tcp::LoopbackServer::bind(addr, options).await
}

async fn wait_for(mut stop: watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopping| *stopping).await;
}
