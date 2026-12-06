//! `mast-windows-service`: the Mast node with the Windows platform and the
//! local API on this user's named pipe, running in the foreground until it
//! is asked to stop. It is what `mastd` will be on Windows, kept in this
//! crate until `mastd` grows a Windows side; `docs/windows.md` says what is
//! left to do.

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("mast-windows-service only does anything on Windows");
    std::process::ExitCode::FAILURE
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    service::main()
}

#[cfg(windows)]
mod service {
    use std::path::PathBuf;
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::time::Duration;

    use anyhow::{anyhow, bail, Context, Result};
    use mast_model::Capabilities;
    use mast_node::{Node, NodeConfig};
    use mast_platform::{
        BoxFuture, Directive, Enforcer, ObservationStream, Observer, Outcome, Platform,
        PlatformError,
    };
    use mast_windows::WindowsPlatform;
    use tokio::sync::watch;

    const USAGE: &str = "\
mast-windows-service - the Mast service for Windows, in the foreground

Run it in the signed-in desktop session; it serves the `mast` command on
this user's named pipe and stops on Ctrl+C or `mast-windows-service stop`.

USAGE:
  mast-windows-service [options]
  mast-windows-service stop      Ask the running service to stop cleanly

OPTIONS:
  --data-dir <dir>      Where the device's database lives
                        (default %LOCALAPPDATA%\\Mast)
  --pipe <name>         The named pipe to serve on
                        (default \\\\.\\pipe\\mast-<user name>)
  --device-name <name>  This device's name (default the computer's name)
  --zone <zone>         IANA time zone (default the system's)
  --idle-ms <ms>        Time without input that counts as idle (default 60000)
  --dry-run             Log what would be enforced instead of doing it";

    struct Options {
        data_dir: PathBuf,
        pipe: String,
        device_name: String,
        zone: String,
        idle_ms: Option<u32>,
        dry_run: bool,
    }

    enum Invocation {
        Run(Options),
        Stop,
        Help,
    }

    fn parse(args: &[String]) -> Result<Invocation> {
        let mut data_dir: Option<PathBuf> = None;
        let mut pipe: Option<String> = None;
        let mut device_name: Option<String> = None;
        let mut zone: Option<String> = None;
        let mut idle_ms: Option<u32> = None;
        let mut dry_run = false;

        let mut i = 0;
        let value = |i: &mut usize, flag: &str| -> Result<String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| anyhow!("{flag} requires a value"))
        };
        while i < args.len() {
            match args[i].as_str() {
                "-h" | "--help" | "help" => return Ok(Invocation::Help),
                "stop" => return Ok(Invocation::Stop),
                "--data-dir" => data_dir = Some(value(&mut i, "--data-dir")?.into()),
                "--pipe" => pipe = Some(value(&mut i, "--pipe")?),
                "--device-name" => device_name = Some(value(&mut i, "--device-name")?),
                "--zone" => zone = Some(value(&mut i, "--zone")?),
                "--idle-ms" => {
                    idle_ms = Some(
                        value(&mut i, "--idle-ms")?
                            .parse()
                            .context("invalid --idle-ms")?,
                    )
                }
                "--dry-run" => dry_run = true,
                other => bail!("unknown option `{other}` (try --help)"),
            }
            i += 1;
        }

        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let data_dir = match data_dir {
            Some(dir) => dir,
            None => PathBuf::from(
                env("LOCALAPPDATA")
                    .ok_or_else(|| anyhow!("LOCALAPPDATA is not set; pass --data-dir"))?,
            )
            .join("Mast"),
        };
        let pipe = match pipe {
            Some(pipe) => pipe,
            None => mast_api::pipe::pipe_name(
                &env("USERNAME").ok_or_else(|| anyhow!("USERNAME is not set; pass --pipe"))?,
            ),
        };
        let zone = match zone.or_else(|| iana_time_zone::get_timezone().ok()) {
            Some(zone) => zone,
            None => {
                log(
                    "can't tell the system's time zone; rules that follow the device's zone \
                     apply as plain blocks until one is given with --zone",
                );
                String::new()
            }
        };
        Ok(Invocation::Run(Options {
            data_dir,
            pipe,
            device_name: device_name
                .or_else(|| env("COMPUTERNAME"))
                .unwrap_or_else(|| "Windows PC".to_owned()),
            zone,
            idle_ms,
            dry_run,
        }))
    }

    fn log(message: impl AsRef<str>) {
        eprintln!("{} {}", chrono_like_time(), message.as_ref());
    }

    /// Seconds since the Unix epoch with milliseconds: enough to line the
    /// log up with event times, without another dependency.
    fn chrono_like_time() -> String {
        let ms = mast_platform::now_ms().0;
        format!("{}.{:03}", ms / 1000, ms % 1000)
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let options = match parse(&args) {
            Ok(Invocation::Run(options)) => options,
            Ok(Invocation::Help) => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Ok(Invocation::Stop) => {
                return if mast_windows::ask_service_to_stop() {
                    println!("asked the service to stop");
                    ExitCode::SUCCESS
                } else {
                    eprintln!("no running mast-windows-service found in this desktop session");
                    ExitCode::FAILURE
                };
            }
            Err(error) => {
                eprintln!("mast-windows-service: {error:#}");
                return ExitCode::FAILURE;
            }
        };
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                eprintln!("mast-windows-service: can't start: {error}");
                return ExitCode::FAILURE;
            }
        };
        let result = runtime.block_on(run(options));
        runtime.shutdown_timeout(Duration::from_secs(1));
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                log(format!("error: {error:#}"));
                ExitCode::FAILURE
            }
        }
    }

    async fn run(options: Options) -> Result<()> {
        std::fs::create_dir_all(&options.data_dir)
            .with_context(|| format!("creating {}", options.data_dir.display()))?;

        let mut platform = WindowsPlatform::detect();
        if let Some(ms) = options.idle_ms {
            platform = platform.with_idle_timeout_ms(ms);
        }
        if options.dry_run {
            platform = platform.into_dry_run().0;
            log("dry run: enforcement is logged, not carried out");
        }
        log(format!("platform: {}", platform.summary()));
        if platform.capabilities().enforce.is_empty() {
            log("nothing can be enforced from here; rules are recorded as unenforced");
        }
        platform.mark_as_service();
        let mut asked_to_stop = platform.shutdown_requested();

        let node = Node::open(NodeConfig::new(
            &options.data_dir,
            &options.device_name,
            &options.zone,
            Arc::new(Logged(platform)),
        ))
        .with_context(|| format!("opening the node in {}", options.data_dir.display()))?;

        // Making the pipe instances fails here if the access rule can't be
        // built; the first instance, made when the server starts, fails if
        // another service already answers on the pipe.
        let instances = mast_windows::user_only_instances(options.pipe.clone())
            .context("preparing the named pipe")?;
        let (stop_tx, stop) = watch::channel(false);
        let mut server = tokio::spawn(mast_api::server::serve_pipe(
            instances,
            Arc::new(node.clone()),
            wait_for(stop.clone()),
        ));
        let mut runner = tokio::spawn({
            let node = node.clone();
            async move { node.run().await }
        });
        let status = node.status().await?;
        log(format!(
            "mast-windows-service {} running: device {} ({}), pipe {}, data {}, zone {}, enforces {}",
            status.version,
            status.device,
            status.device_name,
            options.pipe,
            options.data_dir.display(),
            if options.zone.is_empty() { "unknown" } else { &options.zone },
            status.capabilities.enforce.join(","),
        ));

        let early = tokio::select! {
            _ = tokio::signal::ctrl_c() => None,
            _ = asked_to_stop.wait_for(|stop| *stop) => None,
            result = &mut server => Some(anyhow!("the local API server stopped: {}", describe(result))),
            result = &mut runner => Some(anyhow!("the node stopped: {}", describe(result))),
        };
        log("shutting down");
        node.shutdown();
        let _ = stop_tx.send(true);
        // The node flushes the tracker and the outbox on its way out.
        if !runner.is_finished() {
            match tokio::time::timeout(Duration::from_secs(10), &mut runner).await {
                Ok(Ok(Err(error))) => log(format!("the node stopped with an error: {error}")),
                Ok(_) => {}
                Err(_) => log("the node took too long to stop"),
            }
        }
        if !server.is_finished() {
            let _ = tokio::time::timeout(Duration::from_secs(5), &mut server).await;
        }
        match early {
            Some(error) => Err(error),
            None => {
                log("stopped");
                Ok(())
            }
        }
    }

    fn describe<T: std::fmt::Debug, E: std::fmt::Display>(
        result: Result<Result<T, E>, tokio::task::JoinError>,
    ) -> String {
        match result {
            Ok(Ok(value)) => format!("{value:?}"),
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        }
    }

    async fn wait_for(mut stop: watch::Receiver<bool>) {
        let _ = stop.wait_for(|stopping| *stopping).await;
    }

    /// The platform, with every directive and its outcome written to the log.
    struct Logged(WindowsPlatform);

    impl Observer for Logged {
        fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
            self.0.start()
        }
    }

    impl Enforcer for Logged {
        fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
            Box::pin(async move {
                let outcome = self.0.apply(directive).await;
                log(format!(
                    "directive {} -> {}",
                    serde_json::to_string(directive).unwrap_or_default(),
                    serde_json::to_string(&outcome).unwrap_or_default()
                ));
                outcome
            })
        }
    }

    impl Platform for Logged {
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
    }
}
