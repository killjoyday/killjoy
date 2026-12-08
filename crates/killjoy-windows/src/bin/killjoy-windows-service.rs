//! `killjoy-windows-service`: the Killjoy node with the Windows platform and the
//! local API on this user's named pipe, running in the foreground until it
//! is asked to stop. It is what `killjoyd` will be on Windows, kept in this
//! crate until `killjoyd` grows a Windows side; `docs/windows.md` says what is
//! left to do.

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("killjoy-windows-service only does anything on Windows");
    std::process::ExitCode::FAILURE
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    service::main()
}

#[cfg(windows)]
mod service {
    use std::net::SocketAddr;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::time::Duration;

    use anyhow::{anyhow, bail, Context, Result};
    use killjoy_api::{loopback, server, tcp};
    use killjoy_model::Capabilities;
    use killjoy_node::{Node, NodeConfig};
    use killjoy_platform::{
        BoxFuture, Directive, Enforcer, ObservationStream, Observer, Outcome, Platform,
        PlatformError,
    };
    use killjoy_windows::WindowsPlatform;
    use tokio::sync::watch;

    const USAGE: &str = "\
killjoy-windows-service - the Killjoy service for Windows, in the foreground

Run it in the signed-in desktop session; it serves the `killjoy` command on
this user's named pipe, serves the dashboard on 127.0.0.1:47310, and stops
on Ctrl+C or `killjoy-windows-service stop`.

USAGE:
  killjoy-windows-service [options]
  killjoy-windows-service stop      Ask the running service to stop cleanly

OPTIONS:
  --data-dir <dir>         Where the device's database lives
                           (default %LOCALAPPDATA%\\Killjoy)
  --pipe <name>            The named pipe to serve on
                           (default \\\\.\\pipe\\killjoy-<user name>)
  --device-name <name>     This device's name (default the computer's name)
  --zone <zone>            IANA time zone (default the system's)
  --idle-ms <ms>           Time without input that counts as idle (default 60000)
  --dashboard-port <port>  Loopback TCP port for the dashboard (default 47310;
                           0 picks any free port; also %KILLJOY_DASHBOARD_PORT%)
  --no-dashboard           Do not serve the loopback dashboard
                           (also %KILLJOY_NO_DASHBOARD%=1)
  --dry-run                Log what would be enforced instead of doing it";

    #[derive(Debug, PartialEq, Eq)]
    struct Options {
        data_dir: PathBuf,
        pipe: String,
        device_name: String,
        zone: String,
        idle_ms: Option<u32>,
        dashboard_port: Option<u16>,
        dry_run: bool,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Invocation {
        Run(Options),
        Stop,
        Help,
    }

    fn env_truthy(value: &str) -> bool {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    }

    fn parse(args: &[String]) -> Result<Invocation> {
        parse_with_env(args, |name| {
            std::env::var(name).ok().filter(|v| !v.is_empty())
        })
    }

    fn parse_with_env(args: &[String], env: impl Fn(&str) -> Option<String>) -> Result<Invocation> {
        let mut data_dir: Option<PathBuf> = None;
        let mut pipe: Option<String> = None;
        let mut device_name: Option<String> = None;
        let mut zone: Option<String> = None;
        let mut idle_ms: Option<u32> = None;
        let mut dashboard_port: Option<u16> = None;
        let mut no_dashboard = false;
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
                "--dashboard-port" => {
                    dashboard_port = Some(
                        value(&mut i, "--dashboard-port")?
                            .parse()
                            .context("invalid --dashboard-port")?,
                    )
                }
                "--no-dashboard" => no_dashboard = true,
                "--dry-run" => dry_run = true,
                other => bail!("unknown option `{other}` (try --help)"),
            }
            i += 1;
        }

        let data_dir = match data_dir {
            Some(dir) => dir,
            None => PathBuf::from(
                env("LOCALAPPDATA")
                    .ok_or_else(|| anyhow!("LOCALAPPDATA is not set; pass --data-dir"))?,
            )
            .join("Killjoy"),
        };
        let pipe = match pipe {
            Some(pipe) => pipe,
            None => killjoy_api::pipe::pipe_name(
                &env("USERNAME").ok_or_else(|| anyhow!("USERNAME is not set; pass --pipe"))?,
            ),
        };
        let dashboard_port = if no_dashboard
            || (dashboard_port.is_none()
                && env("KILLJOY_NO_DASHBOARD").is_some_and(|v| env_truthy(&v)))
        {
            None
        } else if let Some(port) = dashboard_port {
            Some(port)
        } else if let Some(raw) = env("KILLJOY_DASHBOARD_PORT") {
            Some(raw.parse().context("invalid KILLJOY_DASHBOARD_PORT")?)
        } else {
            Some(loopback::DEFAULT_PORT)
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
            dashboard_port,
            dry_run,
        }))
    }

    fn log(message: impl AsRef<str>) {
        eprintln!("{} {}", chrono_like_time(), message.as_ref());
    }

    /// Seconds since the Unix epoch with milliseconds: enough to line the
    /// log up with event times, without another dependency.
    fn chrono_like_time() -> String {
        let ms = killjoy_platform::now_ms().0;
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
                return if killjoy_windows::ask_service_to_stop() {
                    println!("asked the service to stop");
                    ExitCode::SUCCESS
                } else {
                    eprintln!("no running killjoy-windows-service found in this desktop session");
                    ExitCode::FAILURE
                };
            }
            Err(error) => {
                eprintln!("killjoy-windows-service: {error:#}");
                return ExitCode::FAILURE;
            }
        };
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                eprintln!("killjoy-windows-service: can't start: {error}");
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

        // Bind the first pipe instance before touching the loopback token or
        // address file, so a duplicate service fails immediately without
        // disturbing the running one.
        let instances = killjoy_windows::user_only_instances(options.pipe.clone())
            .context("preparing the named pipe")?;
        let listener = server::bind_pipe(instances)
            .with_context(|| format!("binding named pipe {}", options.pipe))?;

        let (stop_tx, stop) = watch::channel(false);
        let backend: Arc<dyn killjoy_api::Backend> = Arc::new(node.clone());
        let pipe_path = Path::new(&options.pipe);
        let address_path = loopback::address_path(pipe_path);
        let dashboard = match options.dashboard_port {
            None => {
                let _ = std::fs::remove_file(&address_path);
                None
            }
            Some(port) => match bind_dashboard(pipe_path, &address_path, port).await {
                Ok(bound) => {
                    log(format!(
                        "dashboard listening on http://{}",
                        bound.local_addr()
                    ));
                    Some(tokio::spawn(
                        bound.serve(backend.clone(), wait_for(stop.clone())),
                    ))
                }
                Err(error) => {
                    let _ = std::fs::remove_file(&address_path);
                    log(format!(
                        "dashboard unavailable on 127.0.0.1:{port}: {error}; \
                         the service will keep running and enforcing \
                         (use --dashboard-port or --no-dashboard to change this)"
                    ));
                    None
                }
            },
        };
        let mut server = tokio::spawn(server::serve_pipe_listener(
            listener,
            backend,
            wait_for(stop.clone()),
        ));
        let mut runner = tokio::spawn({
            let node = node.clone();
            async move { node.run().await }
        });
        let status = node.status().await?;
        log(format!(
            "killjoy-windows-service {} running: device {} ({}), pipe {}, data {}, zone {}, enforces {}",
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
        if let Some(dashboard) = dashboard {
            match tokio::time::timeout(Duration::from_secs(5), dashboard).await {
                Ok(Ok(Err(error))) => {
                    log(format!("dashboard server stopped with an error: {error}"))
                }
                Ok(Err(error)) => log(format!("dashboard server task panicked: {error}")),
                Err(_) => log("dashboard server took too long to stop"),
                Ok(Ok(Ok(()))) => {}
            }
        }
        match early {
            Some(error) => Err(error),
            None => {
                log("stopped");
                Ok(())
            }
        }
    }

    async fn bind_dashboard(
        pipe: &Path,
        address_path: &Path,
        port: u16,
    ) -> std::io::Result<tcp::LoopbackServer> {
        let token = tcp::Token::load_or_create(&loopback::token_path(pipe))?;
        let options = tcp::LoopbackOptions::new(token).address_file(address_path);
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        tcp::LoopbackServer::bind(addr, options).await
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

    #[cfg(test)]
    mod tests {
        use super::*;

        fn base_env(name: &str) -> Option<String> {
            match name {
                "LOCALAPPDATA" => Some(r"C:\Users\callu\AppData\Local".to_owned()),
                "USERNAME" => Some("callu".to_owned()),
                "COMPUTERNAME" => Some("THINKPAD".to_owned()),
                _ => None,
            }
        }

        fn strings(items: &[&str]) -> Vec<String> {
            items.iter().map(|s| (*s).to_owned()).collect()
        }

        #[test]
        fn dashboard_defaults_to_loopback_port_and_flags_override() {
            let Invocation::Run(default) =
                parse_with_env(&strings(&["--zone", "UTC"]), base_env).unwrap()
            else {
                panic!("expected Run");
            };
            assert_eq!(default.dashboard_port, Some(loopback::DEFAULT_PORT));

            let Invocation::Run(custom) = parse_with_env(
                &strings(&["--zone", "UTC", "--dashboard-port", "0"]),
                base_env,
            )
            .unwrap() else {
                panic!("expected Run");
            };
            assert_eq!(custom.dashboard_port, Some(0));

            let Invocation::Run(disabled) =
                parse_with_env(&strings(&["--zone", "UTC", "--no-dashboard"]), base_env).unwrap()
            else {
                panic!("expected Run");
            };
            assert_eq!(disabled.dashboard_port, None);
        }

        #[test]
        fn dashboard_env_vars_are_honoured() {
            let env_port = |name: &str| match name {
                "KILLJOY_DASHBOARD_PORT" => Some("48000".to_owned()),
                other => base_env(other),
            };
            let Invocation::Run(opts) =
                parse_with_env(&strings(&["--zone", "UTC"]), env_port).unwrap()
            else {
                panic!("expected Run");
            };
            assert_eq!(opts.dashboard_port, Some(48_000));

            let env_off = |name: &str| match name {
                "KILLJOY_NO_DASHBOARD" => Some("true".to_owned()),
                other => base_env(other),
            };
            let Invocation::Run(opts) =
                parse_with_env(&strings(&["--zone", "UTC"]), env_off).unwrap()
            else {
                panic!("expected Run");
            };
            assert_eq!(opts.dashboard_port, None);

            // Explicit CLI port overrides KILLJOY_NO_DASHBOARD.
            let Invocation::Run(opts) = parse_with_env(
                &strings(&["--zone", "UTC", "--dashboard-port", "49000"]),
                env_off,
            )
            .unwrap() else {
                panic!("expected Run");
            };
            assert_eq!(opts.dashboard_port, Some(49_000));
        }
    }
}
