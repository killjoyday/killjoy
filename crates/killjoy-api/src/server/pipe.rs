//! The local API on a Windows named pipe.

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::watch;

use super::router_with_shutdown;
use crate::Backend;

/// Creates the first instance of the named pipe so a duplicate service (or a
/// squatter) fails immediately before the caller touches any other state.
pub fn bind_pipe<F>(mut instances: F) -> io::Result<PipeListener<F>>
where
    F: FnMut(bool) -> io::Result<NamedPipeServer> + Send + 'static,
{
    let next = instances(true)?;
    Ok(PipeListener { next, instances })
}

/// Serves the API on an already-bound [`PipeListener`] until `shutdown`
/// completes.
pub async fn serve_pipe_listener<F>(
    listener: PipeListener<F>,
    backend: Arc<dyn Backend>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()>
where
    F: FnMut(bool) -> io::Result<NamedPipeServer> + Send + 'static,
{
    let (sender, receiver) = watch::channel(false);
    let sender = Arc::new(sender);
    let app = router_with_shutdown(backend, sender.clone(), receiver);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.await;
            sender.send_replace(true);
        })
        .await
}

/// Serves the API on a named pipe until `shutdown` completes.
///
/// A named pipe has one instance per client, so the server keeps making
/// them. `instances` makes each one: it is called with `true` for the first,
/// which must fail if the pipe already exists (so a second server, or
/// another program squatting on the name, stops this one from starting), and
/// with `false` for every later one. `killjoy-windows` supplies instances that
/// only the current user may open; [`plain_instances`] leaves the access
/// rule to Windows.
pub async fn serve_pipe<F>(
    instances: F,
    backend: Arc<dyn Backend>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()>
where
    F: FnMut(bool) -> io::Result<NamedPipeServer> + Send + 'static,
{
    let listener = bind_pipe(instances)?;
    serve_pipe_listener(listener, backend, shutdown).await
}

/// Pipe instances at `name` with the access rule Windows gives by default,
/// which lets other accounts on the machine read from the pipe. For tests;
/// a real service uses the instances `killjoy-windows` makes.
pub fn plain_instances(
    name: impl Into<String>,
) -> impl FnMut(bool) -> io::Result<NamedPipeServer> + Send + 'static {
    let name = name.into();
    move |first| {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create(&name)
    }
}

/// Always holds one instance nobody has connected to yet.
pub struct PipeListener<F> {
    next: NamedPipeServer,
    instances: F,
}

/// How long to wait before trying again when Windows won't make an instance.
const RETRY: Duration = Duration::from_millis(100);

impl<F> axum::serve::Listener for PipeListener<F>
where
    F: FnMut(bool) -> io::Result<NamedPipeServer> + Send + 'static,
{
    type Io = NamedPipeServer;
    type Addr = ();

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            if self.next.connect().await.is_err() {
                // This instance is broken. Make its replacement before
                // letting go of it, so the pipe never stops existing.
                tokio::time::sleep(RETRY).await;
                if let Ok(fresh) = (self.instances)(false) {
                    self.next = fresh;
                }
                continue;
            }
            // A client is connected. Make the instance the next client will
            // get, then hand this one over.
            loop {
                match (self.instances)(false) {
                    Ok(fresh) => return (std::mem::replace(&mut self.next, fresh), ()),
                    Err(_) => tokio::time::sleep(RETRY).await,
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(())
    }
}
