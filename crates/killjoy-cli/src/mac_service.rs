//! The CLI and Electron ask the same helper to manage the login agent.
use std::process::Command;

use anyhow::{bail, Context, Result};
use killjoy_api::client::Client;
use serde::{Deserialize, Serialize};

use crate::ServiceCommand;

#[derive(Deserialize, Serialize)]
struct Report {
    installed: bool,
    loaded: bool,
    running: bool,
    current: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    api: Option<killjoy_api::Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_error: Option<String>,
}

pub async fn run(command: ServiceCommand, client: Result<Client>, json: bool) -> Result<()> {
    let helper = std::env::current_exe()?.with_file_name("killjoy-macos");
    let verb = match command {
        ServiceCommand::Install => "start",
        ServiceCommand::Uninstall => "remove",
        ServiceCommand::Status => "status",
    };
    let mut cmd = Command::new(helper);
    cmd.arg(verb);
    if !matches!(command, ServiceCommand::Status) {
        let status = cmd.status().context("starting the Mac login helper")?;
        if status.code() == Some(3) {
            bail!("cancelled, no login agent installed");
        }
        if !status.success() {
            bail!("couldn't change the Mac login agent");
        }
        return Ok(());
    }
    let output = cmd.output().context("checking the Mac login agent")?;
    if !output.status.success() {
        bail!("couldn't check the Mac login agent");
    }
    let mut report: Report = serde_json::from_slice(&output.stdout)?;
    match async { Ok::<_, anyhow::Error>(client?.status().await?) }.await {
        Ok(status) => report.api = Some(status),
        Err(error) => report.api_error = Some(error.to_string()),
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Installed  {}\nLoaded     {}\nRunning    {}\nCurrent    {}",
            report.installed, report.loaded, report.running, report.current
        );
        println!(
            "Local API  {}",
            report.api_error.as_deref().unwrap_or("connected")
        );
    }
    Ok(())
}
