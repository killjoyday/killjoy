//! What each command does and prints.

use std::io::{BufRead, Read, Write};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use chrono::Local;
use futures_util::StreamExt;
use killjoy_api::client::{Client, ClientError};
use killjoy_api::*;
use killjoy_model::{
    Action, AddBlockCap, Attestation, ClientId, ClientKind, EventId, Label, LinkPurpose, Mapping,
    MappingOp, PersonId, Place, PlaceZone, RetireTerms, RuleCaps, RuleId, RuleKind, RuleTime,
    Source, StreamClass, Target, TimeMs, Zone,
};
use serde::Serialize;

use crate::{
    format, parse, AccountCommand, AgentCommand, Cli, Command, DeviceCommand, EventCommand,
    PlaceCommand,
};
use crate::{EventsArgs, PairAcceptArgs, ProposalCommand, UnlockCommand, UsageCommand};
use crate::{MapArgs, MapCommand};
use crate::{
    PairCommand, PersonCommand, Range, ReleaseCommand, RetirementCommand, RuleCommand, TargetArgs,
    TermsArgs,
};

pub async fn run(cli: Cli) -> Result<()> {
    if let Command::Browser { command } = cli.command {
        return crate::browser::run(command, cli.socket, cli.json);
    }
    if let Command::Guard { command } = cli.command {
        return crate::guard::run(command, cli.socket, cli.json).await;
    }
    if let Command::Agent { command } = cli.command {
        let out = Out { json: cli.json };
        return run_agent_command(command, out).await;
    }
    if let Command::Mcp {
        agent: Some(dir), ..
    } = cli.command
    {
        let agent = crate::agent::AgentClient::open(&dir)?;
        return crate::mcp::serve_agent(agent).await;
    }
    let client = match cli.socket {
        Some(path) => Ok(Client::new(path)),
        None => Client::from_env(),
    };
    if let Command::Service { command } = cli.command {
        // Installing doesn't need the socket, and status reports on it.
        return crate::service::run(command, client.map_err(Into::into), cli.json).await;
    }
    let client = client?;
    let out = Out { json: cli.json };
    match cli.command {
        Command::Status => status(&client, out).await,
        Command::Account {
            command: AccountCommand::Status,
        } => account_status(&client, out).await,
        Command::Account {
            command:
                AccountCommand::SignIn {
                    accounts,
                    device_name,
                    new,
                    no_open,
                },
        } => {
            let purpose = if new {
                LinkPurpose::Attach
            } else {
                LinkPurpose::Join
            };
            account_link_flow(
                &client,
                out,
                StartAccountLink {
                    purpose,
                    accounts_url: accounts,
                    device_name: device_name.unwrap_or_default(),
                    return_to: None,
                },
                no_open,
            )
            .await
        }
        Command::Account {
            command: AccountCommand::Attach { accounts, no_open },
        } => {
            account_link_flow(
                &client,
                out,
                StartAccountLink {
                    purpose: LinkPurpose::Attach,
                    accounts_url: accounts,
                    device_name: String::new(),
                    return_to: None,
                },
                no_open,
            )
            .await
        }
        Command::Account {
            command: AccountCommand::Detach,
        } => {
            let detached = client.detach_account().await?;
            out.emit(&detached, |_| {
                println!(
                    "Signed out of new-device sign-in. Devices already in your account keep working; new devices will need pairing unless you sign in again."
                );
            })
        }
        Command::Account {
            command: AccountCommand::Cancel,
        } => {
            let cancelled = client.cancel_account_link().await?;
            out.emit(&cancelled, |_| {
                println!("Cancelled sign-in.");
            })
        }
        Command::Account {
            command:
                AccountCommand::Create {
                    relay,
                    signup_token,
                    device_name,
                },
        } => {
            let created = client
                .create_account(&CreateAccount {
                    relay: relay.clone(),
                    signup_token,
                    device_name,
                })
                .await?;
            out.emit(&created, |c| {
                println!("Created account {} on {relay}.", c.account);
                println!("This device is {}, belonging to {}.", c.device, c.person);
            })
        }
        Command::Pair {
            command: PairCommand::Start { relay, device_name },
        } => pair_start(&client, out, relay, device_name).await,
        Command::Pair {
            command: PairCommand::Accept(args),
        } => pair_accept(&client, out, args).await,
        Command::Pair {
            command: PairCommand::Cancel,
        } => {
            let cancelled = client.cancel_pairing().await?;
            out.emit(&cancelled, |c| {
                println!("Cancelled pairing {}.", c.code);
                if !c.withdrawn {
                    println!(
                        "The relay couldn't be reached, so a device there could still answer \
                         the code until it expires; this device won't take the answer up."
                    );
                }
            })
        }
        Command::Pair {
            command:
                PairCommand::Join {
                    code,
                    relay,
                    device_name,
                },
        } => {
            let started = client
                .join_as_person(&JoinAsPerson {
                    relay,
                    code,
                    device_name,
                })
                .await?;
            if out.json {
                println!("{}", serde_json::to_string_pretty(&started)?);
            } else {
                println!(
                    "Answered the invitation. On the device that made it, run: killjoy person admit {}",
                    started.code
                );
                println!(
                    "Waiting (the code expires at {})…",
                    format::time(started.expires_at)
                );
            }
            wait_for_pairing(&client, out, &started).await
        }
        Command::Person {
            command: PersonCommand::Invite,
        } => {
            let started = client.invite_person().await?;
            out.emit(&started, |s| {
                println!("Invitation code: {}", s.code);
                println!(
                    "On the new person's first device, run: killjoy pair join {} --relay <relay> --device-name <name>",
                    s.code
                );
                println!(
                    "Then here: killjoy person admit {} (the code expires at {}).",
                    s.code,
                    format::time(s.expires_at)
                );
            })
        }
        Command::Person {
            command: PersonCommand::Admit { code },
        } => {
            let admitted = client.admit_person(&AdmitPerson { code }).await?;
            out.emit(&admitted, |a| {
                println!(
                    "Admitted {} ({}) as the first device of a new person.",
                    a.name, a.device
                )
            })
        }
        Command::Devices => devices(&client, out).await,
        Command::TimeRelay { relay } => time_relay(&client, out, relay).await,
        Command::Device {
            command: DeviceCommand::Revoke { id },
        } => {
            let id = ClientId::parse(id)?;
            let revoked = client.revoke_device(&id).await?;
            out.emit(&revoked, |r| {
                println!(
                    "Revoked {} as of {}. Stream keys were rotated, so it can't read anything new.",
                    r.device,
                    format::time(r.revoked_at)
                )
            })
        }
        Command::Device {
            command: DeviceCommand::Release { id, yes },
        } => {
            let id = ClientId::parse(id)?;
            if !yes {
                let mut stderr = std::io::stderr();
                writeln!(
                    stderr,
                    "This revokes {id} if it isn't revoked yet, and gives up its rules that this\n\
                     account's devices are missing. It takes seven days from when the relay\n\
                     receives it; until then everything stays blocked, and any device of yours\n\
                     can cancel it. Rules of it that reach no device by then are lost for good."
                )?;
                write!(stderr, "Give up its missing rules? [y/N] ")?;
                stderr.flush()?;
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                let answer = line.trim().to_ascii_lowercase();
                if answer != "y" && answer != "yes" {
                    bail!("cancelled");
                }
            }
            let started = client.release_device(&id).await?;
            out.emit(&started, |s| {
                match s.at {
                    Some(at) => println!(
                        "Giving up {}'s missing rules. It takes effect at {} unless cancelled (release {}).",
                        s.device,
                        format::time(at),
                        s.event
                    ),
                    None => println!(
                        "Giving up {}'s missing rules. It takes effect seven days after it reaches the relay (release {}).",
                        s.device, s.event
                    ),
                }
            })
        }
        Command::Releases => releases(&client, out).await,
        Command::Release {
            command: ReleaseCommand::Cancel { event },
        } => {
            let event = EventId::parse(event)?;
            let recorded = client.cancel_release(&event).await?;
            out.emit(&recorded, |_| println!("Cancelled release {event}."))
        }
        Command::Usage {
            command: None,
            range,
            by,
            active,
        } => usage_summary(&client, out, range, &by, active).await,
        Command::Usage {
            command:
                Some(UsageCommand::Detail {
                    range,
                    device,
                    app,
                    service,
                    category,
                    limit,
                    active,
                    flood,
                }),
            ..
        } => {
            let (from, to) = range_ms(&range)?;
            let query = UsageDetailQuery {
                from,
                to,
                device: device.map(ClientId::parse).transpose()?,
                app,
                service,
                category,
                limit,
                active,
                flood,
            };
            usage_detail(&client, out, query).await
        }
        Command::Events(args) => events(&client, out, args).await,
        Command::Event {
            command: EventCommand::Add { kind, data, time },
        } => {
            let data: serde_json::Value =
                serde_json::from_str(&data).context("--data is not valid JSON")?;
            let time = time.map(|t| parse::time(&t, Local::now())).transpose()?;
            let recorded = client.add_event(&NewEvent { kind, time, data }).await?;
            out.emit(&recorded, |r| println!("Added event {}.", r.event))
        }
        Command::Watch { kind } => watch(&client, out, kind).await,
        Command::Rules => rules(&client, out).await,
        Command::Rule {
            command: RuleCommand::Add { file },
        } => {
            let text = if file == "-" {
                let mut text = String::new();
                std::io::stdin().read_to_string(&mut text)?;
                text
            } else {
                std::fs::read_to_string(&file).with_context(|| format!("reading {file}"))?
            };
            let value: serde_json::Value =
                serde_json::from_str(&text).context("the rule is not valid JSON")?;
            let added = client.add_rule(&NewRule::from_value(value)?).await?;
            let waits = waits_for_acceptance(&client, &added).await;
            out.emit(&added, |added| print_added(added, waits))
        }
        Command::Rule {
            command: RuleCommand::Accept { id },
        } => {
            let id = RuleId::parse(id)?;
            let accepted = client.accept_rule(&id).await?;
            out.emit(&accepted, |_| {
                println!("You accepted rule {id}. It applies to you from now on, and only its owner can retire it.");
            })
        }
        Command::Rule {
            command: RuleCommand::Retire { id },
        } => {
            let id = RuleId::parse(id)?;
            let started = client.retire_rule(&id).await?;
            out.emit(&started, |s| {
                match (s.at, s.needs_approval) {
                    (Some(at), false) => println!("Rule {id} stops applying at {}.", format::time(at)),
                    (Some(at), true) => println!(
                        "Rule {id} stops applying at {} at the earliest, once its approver approves.",
                        format::time(at)
                    ),
                    (None, _) => println!("Rule {id} stops applying once its approver approves."),
                }
                println!("To cancel: killjoy retirement cancel {}", s.event);
            })
        }
        Command::Rule {
            command: RuleCommand::Explain { id },
        } => {
            let id = RuleId::parse(id)?;
            let explained = client.explain_rule(&id).await?;
            out.emit(&explained, print_explanation)
        }
        Command::Rule {
            command: RuleCommand::Way { id },
        } => {
            let id = RuleId::parse(id)?;
            let rules = client.rules().await?;
            let now = client.status().await?.now;
            let state = rules
                .rules
                .into_iter()
                .find(|r| r.rule.id == id && r.retired.is_none())
                .ok_or_else(|| anyhow!("no rule {id} applies"))?;
            let Some(way) = state.way_through else {
                bail!("rule {id} has no way through");
            };
            out.emit(&way, |way| {
                println!("{}", format::way(&way.way));
                if !state.in_force && !state.lifted {
                    println!("It isn't blocking anything now.");
                }
                for line in format::way_state(way, &id, now) {
                    println!("{line}");
                }
            })
        }
        Command::Rule {
            command:
                command @ (RuleCommand::Pass { .. }
                | RuleCommand::Ask { .. }
                | RuleCommand::Claim { .. }),
        } => {
            let (id, use_) = match command {
                RuleCommand::Pass { id } => (id, WayUse::Pass),
                RuleCommand::Ask { id } => (id, WayUse::Ask),
                RuleCommand::Claim { id } => (id, WayUse::Claim),
                _ => unreachable!("matched above"),
            };
            let id = RuleId::parse(id)?;
            let used = client.use_way(&id, use_).await?;
            let now = client.status().await?.now;
            out.emit(&used, |used| {
                for line in format::way_state(&used.way, &id, now) {
                    println!("{line}");
                }
            })
        }
        Command::Retirement {
            command: RetirementCommand::Cancel { event },
        } => {
            let event = EventId::parse(event)?;
            let recorded = client.cancel_retirement(&event).await?;
            out.emit(&recorded, |_| println!("Cancelled retirement {event}."))
        }
        Command::Limit(args) => {
            let template = Template::DailyLimit(DailyLimit {
                target: target(&args.target)?,
                limit_seconds: parse::duration_seconds(&args.per_day)?,
                action: actions(&args.action)?,
                terms: terms(&args.terms)?,
            });
            add_template(&client, out, template).await
        }
        Command::Bedtime(args) => {
            let template = Template::Bedtime(Bedtime {
                days: args
                    .days
                    .as_deref()
                    .map(parse::days)
                    .transpose()?
                    .unwrap_or_default(),
                start: parse::minute_of_day(&args.start)?,
                end: parse::minute_of_day(&args.end)?,
                allow: matchers(&args.allow)?,
                terms: terms(&args.terms)?,
            });
            add_template(&client, out, template).await
        }
        Command::Focus(args) => {
            let template = Template::FocusSession(FocusSession {
                target: target(&args.target)?,
                from: args
                    .from
                    .map(|t| parse::time(&t, Local::now()))
                    .transpose()?,
                duration_ms: parse::duration_ms(&args.duration)?,
                terms: terms(&args.terms)?,
            });
            add_template(&client, out, template).await
        }
        Command::Loop(args) => {
            let template = Template::BreakTheLoop(BreakTheLoop {
                target: target(&args.target)?,
                opens: args.opens,
                within_ms: parse::duration_ms(&args.within)?,
                action: actions(&args.action)?,
                terms: terms(&args.terms)?,
            });
            add_template(&client, out, template).await
        }
        Command::Earn(args) => {
            let template = Template::EarnIt(EarnIt {
                target: target(&args.target)?,
                limit_seconds: parse::duration_seconds(&args.per_day)?,
                earned: Source::Events {
                    kind: args.earned_type,
                    from: args.earned_from.map(ClientId::parse).transpose()?,
                    from_person: None,
                    field: args.earned_field,
                    matching: Default::default(),
                },
                at_least: args.at_least,
                grants_ms: parse::duration_ms(&args.grants)?,
                terms: terms(&args.terms)?,
            });
            add_template(&client, out, template).await
        }
        Command::Lock(args) => {
            let template = Template::LockNow(LockNow {
                duration_ms: parse::duration_ms(&args.duration)?,
                allow: matchers(&args.allow)?,
                terms: terms(&args.terms)?,
            });
            add_template(&client, out, template).await
        }
        Command::Map { command } => {
            let (op, args) = match command {
                MapCommand::Add(args) => (MappingOp::Add, args),
                MapCommand::Remove(args) => (MappingOp::Remove, args),
            };
            map(&client, out, op, args).await
        }
        Command::Decide { app, domain } => {
            if app.is_none() && domain.is_none() {
                bail!("give --app or --domain");
            }
            let decision = client.decide(&DecideQuery { app, domain }).await?;
            out.emit(&decision, print_decision)
        }
        Command::Attest {
            kind,
            subject,
            value,
            detail,
        } => {
            if Attestation::WAYS_THROUGH.contains(&kind.as_str()) {
                bail!(
                    "{kind:?} is the use of a way through, which is recorded only once it is checked: \
                     use killjoy rule pass, killjoy rule ask or killjoy rule claim"
                );
            }
            let recorded = client
                .attest(&Attestation {
                    kind,
                    subject,
                    value,
                    detail,
                    day: None,
                })
                .await?;
            out.emit(&recorded, |r| println!("Recorded attestation {}.", r.event))
        }
        Command::Open { print } => crate::open::open(client.socket(), print),
        Command::Mcp {
            max_retire_hours,
            agent: None,
        } => {
            let max_retire_ms = max_retire_hours
                .checked_mul(3_600_000)
                .ok_or_else(|| anyhow!("--max-retire-hours is too large"))?;
            crate::mcp::serve(client, max_retire_ms).await
        }
        Command::Unlock { command } => run_unlock_command(&client, out, command).await,
        Command::Place { command } => run_place_command(&client, out, command).await,
        Command::Context => show_context(&client, out).await,
        Command::NativeHost { browser, .. } => crate::native_host::serve(client, browser).await,
        Command::Proposals => proposals(&client, out).await,
        Command::Proposal {
            command: ProposalCommand::Accept { event },
        } => proposal_accept(&client, out, event).await,
        Command::Proposal {
            command: ProposalCommand::Decline { event, reason },
        } => proposal_decline(&client, out, event, reason).await,
        Command::Mcp { agent: Some(_), .. } => unreachable!("handled above"),
        Command::Agent { .. } => unreachable!("handled above"),
        Command::Browser { .. } => unreachable!("handled above"),
        Command::Service { .. } => unreachable!("handled above"),
        Command::Guard { .. } => unreachable!("handled above"),
    }
}

async fn run_place_command(client: &Client, out: Out, command: PlaceCommand) -> Result<()> {
    match command {
        PlaceCommand::List => {
            let res = client.places().await?;
            out.emit(&res, |p| {
                if p.places.is_empty() {
                    println!("No places defined.");
                    return;
                }
                for place in &p.places {
                    let here = if place.inside { " [here]" } else { "" };
                    println!(
                        "{}{} ({} zone{}, {} rule{})",
                        place.name,
                        here,
                        place.zones.len(),
                        if place.zones.len() == 1 { "" } else { "s" },
                        place.rule_count,
                        if place.rule_count == 1 { "" } else { "s" },
                    );
                    for z in &place.zones {
                        let matched = if z.matched { " *matched*" } else { "" };
                        let removing = z
                            .removing_at
                            .map(|t| format!(" (removing at {})", format::time(t)))
                            .unwrap_or_default();
                        match &z.zone {
                            PlaceZone::Circle { lat, lon, radius_m } => {
                                println!(
                                    "  - circle {:.5}, {:.5} (r={:.0}m){}{}",
                                    lat, lon, radius_m, matched, removing
                                );
                            }
                            PlaceZone::Wifi { ssid } => {
                                println!("  - wifi {:?}{}{}", ssid, matched, removing);
                            }
                        }
                    }
                }
            })
        }
        PlaceCommand::AddCircle {
            name,
            lat,
            lon,
            radius_m,
        } => {
            let rec = client
                .change_place(&Place {
                    op: MappingOp::Add,
                    name: name.clone(),
                    zone: PlaceZone::Circle { lat, lon, radius_m },
                })
                .await?;
            out.emit(&rec, |r| {
                println!(
                    "Added circle ({:.5}, {:.5}, r={:.0}m) to {} ({}).",
                    lat, lon, radius_m, name, r.event
                );
            })
        }
        PlaceCommand::RemoveCircle {
            name,
            lat,
            lon,
            radius_m,
        } => {
            let rec = client
                .change_place(&Place {
                    op: MappingOp::Remove,
                    name: name.clone(),
                    zone: PlaceZone::Circle { lat, lon, radius_m },
                })
                .await?;
            out.emit(&rec, |r| {
                println!("Recorded removal from {} ({}).", name, r.event);
            })
        }
        PlaceCommand::AddWifi { name, ssid } => {
            let rec = client
                .change_place(&Place {
                    op: MappingOp::Add,
                    name: name.clone(),
                    zone: PlaceZone::Wifi { ssid: ssid.clone() },
                })
                .await?;
            out.emit(&rec, |r| {
                println!("Added Wi-Fi {:?} to {} ({}).", ssid, name, r.event);
            })
        }
        PlaceCommand::RemoveWifi { name, ssid } => {
            let rec = client
                .change_place(&Place {
                    op: MappingOp::Remove,
                    name: name.clone(),
                    zone: PlaceZone::Wifi { ssid: ssid.clone() },
                })
                .await?;
            out.emit(&rec, |r| {
                println!("Recorded Wi-Fi removal from {} ({}).", name, r.event);
            })
        }
    }
}

async fn show_context(client: &Client, out: Out) -> Result<()> {
    let res = client.context().await?;
    out.emit(&res, |c| {
        if c.entries.is_empty() && c.locations.is_empty() {
            println!("No context or location reported yet.");
            return;
        }
        for e in &c.entries {
            println!(
                "context {} = {:?} (at {})",
                e.key,
                e.value,
                format::time(e.observed_at)
            );
        }
        for loc in &c.locations {
            let label = if loc.device_name.is_empty() {
                loc.device.to_string()
            } else {
                loc.device_name.clone()
            };
            match (loc.lat, loc.lon) {
                (Some(lat), Some(lon)) => {
                    let acc = loc
                        .accuracy_m
                        .map(|a| format!(" ±{:.0}m", a))
                        .unwrap_or_default();
                    println!(
                        "location {}: {:.5}, {:.5}{} (at {})",
                        label,
                        lat,
                        lon,
                        acc,
                        format::time(loc.observed_at)
                    );
                }
                _ => {
                    println!(
                        "location {}: unavailable (at {})",
                        label,
                        format::time(loc.observed_at)
                    );
                }
            }
        }
        if !c.inside_places.is_empty() {
            println!("inside places: {}", c.inside_places.join(", "));
        }
        println!("needs location: {}", c.needs_location);
    })
}

async fn run_agent_command(command: AgentCommand, out: Out) -> Result<()> {
    match command {
        AgentCommand::Pair { relay, name, dir } => {
            let dir = match dir {
                Some(d) => d,
                None => crate::agent::default_agent_dir()?,
            };
            let status = crate::agent::pair_agent(&relay, &name, &dir).await?;
            out.emit(&status, |s| {
                println!("Paired agent {} ({}).", s.name, s.client);
                println!("Saved to {}", dir.join("agent.json").display());
                if let Some(grant) = &s.grant {
                    println!("Grant: {}", grant.describe_capabilities(ClientKind::Agent));
                }
            })
        }
        AgentCommand::Status { dir } => {
            let dir = match dir {
                Some(d) => d,
                None => crate::agent::default_agent_dir()?,
            };
            let agent = crate::agent::AgentClient::open(&dir)?;
            let status = agent.status().await?;
            out.emit(&status, |s| {
                println!("Agent:   {} ({})", s.name, s.client);
                println!("Account: {} on {}", s.account, s.relay);
                println!("Valid:   {}", if s.valid { "yes" } else { "no" });
                if let Some(grant) = &s.grant {
                    println!(
                        "Grant:   {}",
                        grant.describe_capabilities(ClientKind::Agent)
                    );
                }
                println!("Streams: {} readable", s.readable_streams.len());
            })
        }
    }
}

async fn run_unlock_command(client: &Client, out: Out, command: UnlockCommand) -> Result<()> {
    match command {
        UnlockCommand::Request {
            rule,
            note,
            expires_in,
        } => {
            let rule_id = RuleId::parse(rule)?;
            let expires_in_ms = expires_in
                .as_deref()
                .map(|s| parse::duration_seconds(s).map(|sec| u64::from(sec) * 1000))
                .transpose()?;
            let created = client
                .request_unlock(
                    &rule_id,
                    &RequestUnlock {
                        note,
                        expires_in_ms,
                    },
                )
                .await?;
            out.emit(&created, |c| {
                println!(
                    "Requested unlock {} (expires at {}).",
                    c.event,
                    format::time(c.expires_at)
                );
            })
        }
        UnlockCommand::List {
            status,
            for_me,
            rule,
        } => {
            let status = match status {
                None => None,
                Some(s) => Some(
                    serde_json::from_value::<UnlockRequestStatus>(serde_json::Value::String(s))
                        .map_err(|_| {
                            anyhow!("--status is open, pending_sync, granted, declined or expired")
                        })?,
                ),
            };
            let rule = rule.map(RuleId::parse).transpose()?;
            let list = client
                .unlock_requests(&UnlockRequestsQuery {
                    status,
                    for_me,
                    rule,
                })
                .await?;
            out.emit(&list, |l| {
                if l.requests.is_empty() {
                    println!("No unlock requests.");
                    return;
                }
                for req in &l.requests {
                    let rule_label = if req.rule_name.is_empty() {
                        req.rule.as_str()
                    } else {
                        req.rule_name.as_str()
                    };
                    println!(
                        "{}  {:?}  {} ({} min)  expires {}",
                        req.event,
                        req.status,
                        rule_label,
                        req.opens_minutes,
                        format::time(req.expires_at)
                    );
                    if let Some(cond) = &req.condition {
                        println!("  condition: {cond}");
                    }
                    if let Some(note) = &req.note {
                        println!("  note:      {note}");
                    }
                    if let Some(ans) = &req.answer {
                        let note_str = ans
                            .note
                            .as_deref()
                            .map(|n| format!(" — {n}"))
                            .unwrap_or_default();
                        println!("  answer:    {:?}{note_str}", ans.decision);
                    }
                }
            })
        }
        UnlockCommand::Grant { event, note } => {
            let event_id = EventId::parse(event)?;
            let ans = client
                .answer_unlock_request(
                    &event_id,
                    &AnswerUnlock {
                        decision: killjoy_model::UnlockDecision::Grant,
                        note,
                    },
                )
                .await?;
            out.emit(&ans, |a| match a.lifted_until {
                Some(until) => println!(
                    "Granted unlock {} (lifted until {}).",
                    a.request,
                    format::time(until)
                ),
                None => println!("Granted unlock {}.", a.request),
            })
        }
        UnlockCommand::Decline { event, note } => {
            let event_id = EventId::parse(event)?;
            let ans = client
                .answer_unlock_request(
                    &event_id,
                    &AnswerUnlock {
                        decision: killjoy_model::UnlockDecision::Decline,
                        note,
                    },
                )
                .await?;
            out.emit(&ans, |a| println!("Declined unlock {}.", a.request))
        }
    }
}

/// Text or JSON output.
#[derive(Clone, Copy)]
struct Out {
    json: bool,
}

impl Out {
    fn emit<T: Serialize>(self, value: &T, human: impl FnOnce(&T)) -> Result<()> {
        if self.json {
            println!("{}", serde_json::to_string_pretty(value)?);
        } else {
            human(value);
        }
        Ok(())
    }
}

fn range_ms(range: &Range) -> Result<(TimeMs, TimeMs)> {
    let now = Local::now();
    let from = match &range.from {
        Some(text) => parse::time(text, now)?,
        None => parse::start_of_day(now)?,
    };
    let to = match &range.to {
        Some(text) => parse::time(text, now)?,
        None => TimeMs(now.timestamp_millis()),
    };
    if to < from {
        bail!("--to is before --from");
    }
    Ok((from, to))
}

fn target(args: &TargetArgs) -> Result<Target> {
    if args.everything {
        return Ok(Target::AllExcept(Vec::new()));
    }
    if !args.all_except.is_empty() {
        return Ok(Target::AllExcept(matchers(&args.all_except)?));
    }
    if args.any.is_empty() {
        bail!("say what the rule applies to with --target (or --all-except, or --everything)");
    }
    Ok(Target::Any(matchers(&args.any)?))
}

fn matchers(texts: &[String]) -> Result<Vec<killjoy_model::Matcher>> {
    texts.iter().map(|t| parse::matcher(t)).collect()
}

/// The actions given, or the templates' default: block and close the app.
fn actions(texts: &[String]) -> Result<Vec<Action>> {
    if texts.is_empty() {
        return Ok(vec![Action::Block { close: true }]);
    }
    texts.iter().map(|t| parse::action(t)).collect()
}

fn terms(args: &TermsArgs) -> Result<Terms> {
    let mut time = RuleTime::default();
    if let Some(zone) = &args.zone {
        time.zone = Zone::from(zone.clone());
    }
    if let Some(resets) = &args.day_resets {
        time.day_resets = parse::minute_of_day(resets)?;
    }
    let retire = args
        .retire_delay
        .as_deref()
        .map(parse::duration_ms)
        .transpose()?
        .map(|delay_ms| RetireTerms {
            delay_ms,
            ..RetireTerms::default()
        });
    Ok(Terms {
        time,
        retire,
        name: args.name.clone(),
        only: None,
    })
}

async fn add_template(client: &Client, out: Out, template: Template) -> Result<()> {
    let added = client.add_from_template(&template).await?;
    let waits = waits_for_acceptance(client, &added).await;
    out.emit(&added, |added| print_added(added, waits))
}

/// Whether a rule just added counts only once its subject accepts it: it is
/// about someone else, and the service says it is waiting.
async fn waits_for_acceptance(client: &Client, added: &RuleAdded) -> bool {
    if added.rule.owner == added.rule.subject {
        return false;
    }
    client.rules().await.is_ok_and(|rules| {
        rules
            .rules
            .iter()
            .any(|state| state.rule.id == added.rule.id && state.awaiting_acceptance)
    })
}

fn print_added(added: &RuleAdded, waits: bool) {
    let rule = &added.rule;
    let name = if rule.name.is_empty() {
        String::new()
    } else {
        format!(" ({})", rule.name)
    };
    if waits {
        println!(
            "Added {} {}{name}. It counts once {} accepts it on one of their devices (killjoy rule accept {}).",
            if rule.kind == RuleKind::Block { "block" } else { "allow" },
            rule.id,
            rule.subject,
            rule.id
        );
        println!("  target   {}", format::target(&rule.target));
        if rule.kind == RuleKind::Block {
            println!("  action   {}", format::actions(&rule.action));
            println!("  retiring {}", format::retire_terms(&rule.retire));
        }
        return;
    }
    match rule.kind {
        RuleKind::Block => {
            println!("Added block {}{name}. It applies at once.", rule.id);
            println!("  target   {}", format::target(&rule.target));
            println!("  action   {}", format::actions(&rule.action));
            println!("  retiring {}", format::retire_terms(&rule.retire));
        }
        RuleKind::Allow => {
            println!("Added allow {}{name}.", rule.id);
            println!("  target   {}", format::target(&rule.target));
            println!(
                "  It wins against each existing block once it has stood for that block's retirement terms."
            );
        }
    }
}

async fn status(client: &Client, out: Out) -> Result<()> {
    let status = client.status().await?;
    out.emit(&status, |s| {
        let mut t = format::Table::new(&["", ""]);
        t.row(vec![
            "Device".into(),
            format!("{} ({})", s.device_name, s.device),
        ]);
        t.row(vec!["Person".into(), s.person.to_string()]);
        t.row(vec!["Platform".into(), s.capabilities.platform.clone()]);
        t.row(vec![
            "Observes".into(),
            list_or_none(&s.capabilities.observe),
        ]);
        t.row(vec![
            "Enforces".into(),
            list_or_none(&s.capabilities.enforce),
        ]);
        t.row(vec![
            "Account".into(),
            match &s.account {
                None => "none (standalone)".into(),
                Some(a) => format!("{} on {}", a.account, a.relay),
            },
        ]);
        if let Some(a) = &s.account {
            let heard = a
                .last_heard
                .map(|t| format!(", last heard {}", format::time(t)))
                .unwrap_or_default();
            let state = if a.revoked {
                "revoked — this device was removed from the account"
            } else if a.connected {
                "connected"
            } else {
                "disconnected"
            };
            t.row(vec!["Relay".into(), format!("{state}{heard}")]);
            if a.revoked {
                t.row(vec![
                    "Rejoin".into(),
                    format!(
                        "killjoy pair start --relay {} --device-name {}",
                        a.relay, s.device_name
                    ),
                ]);
            }
        }
        let (clock, advice) = clock_words(s);
        t.row(vec!["Clock".into(), clock]);
        if let Some(advice) = advice {
            t.row(vec!["".into(), advice]);
        }
        if let Some(zone) = &s.zone {
            t.row(vec!["Zone".into(), zone.clone()]);
        }
        t.row(vec![
            "Outbox".into(),
            format!("{} event{} to send", s.outbox, plural(s.outbox)),
        ]);
        if s.rejected > 0 {
            t.row(vec![
                "Rejected".into(),
                format!(
                    "{} event{} refused by the relay",
                    s.rejected,
                    plural(s.rejected)
                ),
            ]);
        }
        if s.dropped > 0 {
            t.row(vec![
                "Dropped".into(),
                format!(
                    "{} incoming event{} failed checks",
                    s.dropped,
                    plural(s.dropped)
                ),
            ]);
        }
        if let Some(error) = &s.relay_error {
            t.row(vec!["Relay error".into(), error.clone()]);
        }
        t.row(vec![
            "Version".into(),
            format!("{} (rule model {})", s.version, s.model_version),
        ]);
        // The header row is blank for this table.
        t.print_body();
    })
}

/// How Killjoy's clock compares with the device's, in words, and what to do
/// when it is behind and nothing corrects it.
fn clock_words(s: &Status) -> (String, Option<String>) {
    let c = &s.clock;
    let gap = format::duration_ms(c.ahead_ms.unsigned_abs());
    let compared = if c.ahead_ms.abs() < 2 * TimeMs::SECOND {
        "agrees with this device's clock".to_owned()
    } else if c.ahead_ms > 0 {
        format!("{gap} behind this device's clock")
    } else {
        format!("{gap} ahead of this device's clock")
    };
    let kept = match (&s.account, &c.time_relay) {
        (Some(_), _) if c.corrected => "; the account's relay keeps it right".to_owned(),
        (None, Some(relay)) => format!("; kept right by asking {relay} the time"),
        (None, None) if c.corrected => {
            "; kept right by the time this device gets from the network".to_owned()
        }
        _ => "; nothing corrects it".to_owned(),
    };
    let advice = (!c.corrected && c.ahead_ms >= TimeMs::MINUTE).then(|| {
        "Killjoy counts only time this device is on, so after it has been off its clock \
         runs behind and schedules and the daily reset come late. To keep it right, \
         ask a relay the time (`killjoy time-relay <relay address>`; nothing else is sent) \
         or set up an account."
            .to_owned()
    });
    (format!("{compared}{kept}"), advice)
}

async fn time_relay(client: &Client, out: Out, relay: String) -> Result<()> {
    let relay = (!relay.eq_ignore_ascii_case("off")).then_some(relay);
    let clock = client.set_time_relay(&SetTimeRelay { relay }).await?;
    out.emit(&clock, |c| match &c.time_relay {
        Some(relay) => println!(
            "While this device has no account, Killjoy asks {relay} the time, and nothing else."
        ),
        None => println!(
            "Killjoy no longer asks a relay the time. Time this device is off stays lost until \
             it has an account."
        ),
    })
}

fn plural(n: u64) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn list_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "nothing".into()
    } else {
        items.join(", ")
    }
}

async fn account_status(client: &Client, out: Out) -> Result<()> {
    let status = client.account_sign_in_status().await?;
    out.emit(&status, |s| {
        let mut t = format::Table::new(&["", ""]);
        let sign_in = if !s.has_account {
            "not signed in (this computer only)".to_owned()
        } else if s.signed_in {
            "signed in (new devices can join by signing in)".to_owned()
        } else {
            "not signed in (new devices join by pairing)".to_owned()
        };
        t.row(vec!["Account".into(), sign_in]);
        if s.has_account && !s.can_attach {
            if let Some(reason) = &s.attach_blocked_reason {
                t.row(vec!["Sign-in".into(), format!("unavailable: {reason}")]);
            }
        }
        if let Some(link) = &s.link {
            let desc = match link {
                AccountLinkState::Waiting {
                    url,
                    check_code: Some(code),
                    expires_at,
                    ..
                } => format!(
                    "waiting ({code}, expires at {}): {url}",
                    format::time(*expires_at)
                ),
                AccountLinkState::Waiting {
                    check_code: None,
                    expires_at,
                    ..
                } => format!(
                    "waiting for browser (expires at {})",
                    format::time(*expires_at)
                ),
                AccountLinkState::Done { .. } => "signed in".to_owned(),
                AccountLinkState::Failed { reason } => format!("failed: {reason}"),
                AccountLinkState::Cancelled => "cancelled".to_owned(),
            };
            t.row(vec!["Status".into(), desc]);
        }
        t.print_body();
    })
}

async fn account_link_flow(
    client: &Client,
    out: Out,
    mut request: StartAccountLink,
    no_open: bool,
) -> Result<()> {
    let mut loopback_task = None;
    let started = if !no_open && crate::open::can_open_browser() {
        match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => {
                let port = listener.local_addr()?.port();
                let mut same_req = request.clone();
                same_req.return_to = Some(format!("http://127.0.0.1:{port}/return"));
                let started = client.start_account_link(&same_req).await?;
                if crate::open::open_url(&started.url).is_ok() {
                    let link_id = started.id.clone();
                    let complete_client = client.clone();
                    loopback_task = Some(tokio::spawn(async move {
                        serve_cli_loopback_return(listener, link_id, complete_client).await;
                    }));
                    started
                } else {
                    // Could not launch a browser on this machine: fall back to
                    // the other-device check-code path.
                    let _ = client.cancel_account_link().await;
                    drop(listener);
                    request.return_to = None;
                    client.start_account_link(&request).await?
                }
            }
            Err(_) => {
                request.return_to = None;
                client.start_account_link(&request).await?
            }
        }
    } else {
        request.return_to = None;
        client.start_account_link(&request).await?
    };

    if out.json {
        println!("{}", serde_json::to_string_pretty(&started)?);
    } else if let Some(code) = &started.check_code {
        println!("Open:       {}", started.url);
        println!("Check code: {code}");
        println!(
            "Confirm the browser shows this exact code so nobody else's device can be added to your account."
        );
        println!("Waiting (expires at {})…", format::time(started.expires_at));
    } else {
        println!("Finish signing in in your browser.");
        println!("Waiting (expires at {})…", format::time(started.expires_at));
    }
    let result = wait_for_account_link(client, out, &started).await;
    if let Some(handle) = loopback_task {
        handle.abort();
    }
    result
}

/// Accepts the single browser redirect to `http://127.0.0.1:<port>/return?link=...&code=...`
/// and delivers the one-time return code to the daemon.
async fn serve_cli_loopback_return(
    listener: tokio::net::TcpListener,
    expected_link_id: String,
    client: Client,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const OK_HTML: &str = "<!doctype html><html lang=en><meta charset=utf-8>\
<title>Signed in — Killjoy</title>\
<body><h1>Signed in</h1><p>You can close this tab and return to your terminal.</p></body></html>";
    const ERR_HTML: &str = "<!doctype html><html lang=en><meta charset=utf-8>\
<title>Sign-in expired — Killjoy</title>\
<body><h1>Sign-in expired</h1><p>This sign-in request is no longer active.</p></body></html>";

    while let Ok((mut stream, _)) = listener.accept().await {
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let head = loop {
            let Ok(n) = stream.read(&mut buf).await else {
                break None;
            };
            if n == 0 {
                break None;
            }
            raw.extend_from_slice(&buf[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break Some(String::from_utf8_lossy(&raw[..pos]).into_owned());
            }
            if raw.len() > 16 * 1024 {
                break None;
            }
        };
        let Some(head) = head else {
            continue;
        };
        let mut words = head.split_whitespace();
        let method = words.next().unwrap_or("");
        let target = words.next().unwrap_or("");
        if method != "GET" || !target.starts_with("/return") {
            let reply = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(reply.as_bytes()).await;
            continue;
        }
        let parsed = url::Url::parse(&format!("http://127.0.0.1{target}")).ok();
        let mut link = String::new();
        let mut code = String::new();
        if let Some(u) = parsed {
            for (k, v) in u.query_pairs() {
                if k == "link" {
                    link = v.into_owned();
                } else if k == "code" {
                    code = v.into_owned();
                }
            }
        }
        let ok = link == expected_link_id
            && !code.is_empty()
            && client
                .complete_account_link(&CompleteAccountLink { id: link, code })
                .await
                .is_ok();
        let (status, body) = if ok {
            ("200 OK", OK_HTML)
        } else {
            ("400 Bad Request", ERR_HTML)
        };
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
             Content-Security-Policy: default-src 'none'\r\n\
             Cache-Control: no-store\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        if ok {
            return;
        }
    }
}

async fn wait_for_account_link(
    client: &Client,
    out: Out,
    started: &AccountLinkStarted,
) -> Result<()> {
    let give_up = started.expires_at.plus(30 * TimeMs::SECOND);
    loop {
        let state = match client.account_link().await {
            Ok(state) => state,
            Err(ClientError::Api(error)) if error.code == ErrorCode::NotFound => {
                bail!("sign-in was cancelled")
            }
            Err(error) => return Err(error.into()),
        };
        match &state {
            AccountLinkState::Waiting { .. } => {
                if Local::now().timestamp_millis() > give_up.0 {
                    bail!("sign-in expired before the browser finished");
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            AccountLinkState::Done { purpose, .. } => {
                let purpose = *purpose;
                return out.emit(&state, |_| match purpose {
                    LinkPurpose::Join => {
                        println!("Signed in. This computer is now part of your Killjoy account.")
                    }
                    LinkPurpose::Attach => {
                        println!(
                            "Signed in. New devices can now join your Killjoy account by signing in."
                        )
                    }
                });
            }
            AccountLinkState::Failed { reason } => {
                if out.json {
                    println!("{}", serde_json::to_string_pretty(&state)?);
                }
                bail!("sign-in failed: {reason}");
            }
            AccountLinkState::Cancelled => {
                if out.json {
                    println!("{}", serde_json::to_string_pretty(&state)?);
                }
                bail!("sign-in was cancelled");
            }
        }
    }
}

async fn pair_start(client: &Client, out: Out, relay: String, device_name: String) -> Result<()> {
    let started = client
        .start_pairing(&StartPairing { relay, device_name })
        .await?;
    if out.json {
        println!("{}", serde_json::to_string_pretty(&started)?);
    } else {
        println!("Pairing code: {}", started.code);
        println!(
            "On a device already on the account, run: killjoy pair accept {}",
            started.code
        );
        println!(
            "Waiting (the code expires at {})…",
            format::time(started.expires_at)
        );
    }
    wait_for_pairing(client, out, &started).await
}

/// Waits for the node to finish a pairing this device started, as a new
/// device of the account or as a new person's first device.
async fn wait_for_pairing(client: &Client, out: Out, started: &PairingStarted) -> Result<()> {
    // Give up a little after the code expires, in case the node never says.
    let give_up = started.expires_at.plus(30 * TimeMs::SECOND);
    loop {
        let state = match client.pairing().await {
            Ok(state) => state,
            Err(ClientError::Api(error)) if error.code == ErrorCode::NotFound => {
                bail!("the pairing was cancelled")
            }
            Err(error) => return Err(error.into()),
        };
        match &state {
            PairingState::Waiting { .. } => {
                if Local::now().timestamp_millis() > give_up.0 {
                    bail!("the pairing code expired before another device accepted it");
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            PairingState::Done { account, .. } => {
                let account = account.clone();
                return out.emit(&state, |_| {
                    println!("Paired: this device is now on account {account}.")
                });
            }
            PairingState::Failed { reason } => {
                if out.json {
                    println!("{}", serde_json::to_string_pretty(&state)?);
                }
                bail!("pairing failed: {reason}");
            }
        }
    }
}

async fn releases(client: &Client, out: Out) -> Result<()> {
    let releases = client.releases().await?;
    out.emit(&releases, |r| {
        if r.missing.is_empty() && r.releases.is_empty() {
            println!("This device isn't missing rules from any device.");
        }
        for m in &r.missing {
            let name = if m.name.is_empty() { "unnamed device" } else { &m.name };
            let why = if m.pruned {
                "asked the relay to delete rules events"
            } else {
                "sent rules events this device doesn't hold"
            };
            let state = if m.blocking {
                "everything is blocked because of it"
            } else {
                "its missing rules were given up"
            };
            let revoked = if m.revoked { ", revoked" } else { "" };
            println!("{name} ({}{revoked}): {why}; {state}.", m.device);
            if m.blocking {
                match m.released_at {
                    Some(at) => println!("  A release lifts the block at {}.", format::time(at)),
                    None if m.revoked => {
                        println!("  To give up its missing rules: killjoy device release {}", m.device)
                    }
                    None => println!(
                        "  If it is lost, revoke it and give up its missing rules: killjoy device release {}",
                        m.device
                    ),
                }
            }
        }
        for x in &r.releases {
            let when = match x.at {
                Some(at) => format::time(at),
                None => "seven days after it reaches the relay".into(),
            };
            let mut notes = Vec::new();
            if x.cancelled {
                notes.push("cancelled");
            }
            if !x.counts_here {
                notes.push("doesn't count here");
            }
            if x.can_cancel {
                notes.push("can be cancelled");
            }
            let notes = if notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", notes.join(", "))
            };
            println!(
                "Release {} of {} by {}: takes effect {when}{notes}.",
                x.event,
                if x.device_name.is_empty() { x.device.as_str() } else { &x.device_name },
                if x.by_name.is_empty() { x.by.as_str() } else { &x.by_name },
            );
        }
    })
}

async fn devices(client: &Client, out: Out) -> Result<()> {
    let devices = client.devices().await?;
    out.emit(&devices, |d| {
        let mut t = format::Table::new(&[
            "",
            "NAME",
            "KIND",
            "ID",
            "GRANT",
            "LAST HEARTBEAT",
            "ENFORCES",
        ]);
        for device in &d.devices {
            t.row(vec![
                if device.this_device { "*" } else { "" }.into(),
                device.name.clone(),
                format!("{:?}", device.kind).to_lowercase(),
                device.id.to_string(),
                format_device_grant(device),
                device
                    .last_heartbeat
                    .map(format::time)
                    .unwrap_or_else(|| "never".into()),
                device
                    .capabilities
                    .as_ref()
                    .map(|c| list_or_none(&c.enforce))
                    .unwrap_or_else(|| "unknown".into()),
            ]);
        }
        t.print();
    })
}

async fn usage_summary(
    client: &Client,
    out: Out,
    range: Range,
    by: &str,
    active: bool,
) -> Result<()> {
    let (from, to) = range_ms(&range)?;
    let group_by: GroupBy = serde_json::from_value(serde_json::Value::String(by.into()))
        .map_err(|_| anyhow!("--by is category, service, app, domain, section or device"))?;
    let summary = client
        .usage_summary(&UsageSummaryQuery {
            from,
            to,
            group_by,
            active,
        })
        .await?;
    out.emit(&summary, |s| {
        println!(
            "Usage by {} from {} to {}",
            s.group_by.as_str(),
            format::time(s.from),
            format::time(s.to)
        );
        if s.groups.is_empty() {
            println!("No usage recorded.");
            return;
        }
        let mut t = format::Table::new(&[&s.group_by.as_str().to_uppercase(), "TIME", "SHARE"]);
        for g in &s.groups {
            let key = match (&g.name, &g.key) {
                (Some(name), Some(key)) => format!("{name} ({key})"),
                (None, Some(key)) => key.clone(),
                (_, None) => "(unlabelled)".into(),
            };
            let share = (g.seconds * 100).checked_div(s.total_seconds).unwrap_or(0);
            t.row(vec![
                key,
                format::duration_secs(g.seconds),
                format!("{share}%"),
            ]);
        }
        t.row(vec![
            "Total".into(),
            format::duration_secs(s.total_seconds),
            String::new(),
        ]);
        t.print();
    })
}

fn print_explanation(e: &killjoy_api::RuleExplanation) {
    if e.aggregates.is_empty() {
        println!("Rule {} has no limit over its target to explain.", e.rule);
        return;
    }
    let dash = || "-".to_owned();
    for a in &e.aggregates {
        let source = serde_json::to_value(&a.source)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "events".to_owned());
        println!(
            "Aggregate {} ({source}): {} of {} since {}; this device {}{}.",
            a.index,
            a.value,
            a.limit,
            format::time(a.window_start),
            a.own,
            if a.contributions.is_empty() {
                String::new()
            } else {
                format!(
                    ", other devices {}",
                    a.contributions
                        .iter()
                        .map(|c| format!("{} {}", c.name.as_deref().unwrap_or("?"), c.value))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        );
        let mut t = format::Table::new(&["START", "TIME", "WHY", "WHAT", "EVENT"]);
        for c in &a.counted {
            let what = c
                .domain
                .clone()
                .or_else(|| c.app.clone())
                .or_else(|| c.service.clone())
                .unwrap_or_else(dash);
            t.row(vec![
                format::time(c.start),
                format::duration_secs(u64::try_from(c.end.since(c.start) / 1000).unwrap_or(0)),
                c.basis.map_or_else(dash, |b| b.name().to_owned()),
                if c.items > 0 {
                    format!("{what} ({} items)", c.items)
                } else {
                    what
                },
                c.event.to_string(),
            ]);
        }
        t.print();
    }
}

async fn usage_detail(client: &Client, out: Out, query: UsageDetailQuery) -> Result<()> {
    let detail = client.usage_detail(&query).await?;
    out.emit(&detail, |d| {
        if d.intervals.is_empty() {
            println!("No usage recorded.");
            return;
        }
        let mut t = format::Table::new(&[
            "START",
            "TIME",
            "WHY",
            "DEVICE",
            "APP OR DOMAIN",
            "SERVICE",
            "CATEGORY",
        ]);
        let dash = || "-".to_owned();
        for i in &d.intervals {
            t.row(vec![
                format::time(i.start),
                format::duration_secs(u64::from(i.usage.seconds)),
                i.basis.map_or_else(dash, |b| b.name().to_owned()),
                i.device.to_string(),
                i.usage
                    .app
                    .clone()
                    .or_else(|| i.usage.domain.clone())
                    .unwrap_or_else(dash),
                i.usage.service.clone().unwrap_or_else(dash),
                i.usage.category.clone().unwrap_or_else(dash),
            ]);
        }
        t.print();
    })
}

async fn events(client: &Client, out: Out, args: EventsArgs) -> Result<()> {
    let now = Local::now();
    let query = EventsQuery {
        kind: args.kind,
        stream_class: args
            .stream_class
            .map(|c| {
                serde_json::from_value::<StreamClass>(serde_json::Value::String(c))
                    .map_err(|_| anyhow!("--class is summary, rules, state, detail or ext"))
            })
            .transpose()?,
        sender: args.sender.map(ClientId::parse).transpose()?,
        from: args.from.map(|t| parse::time(&t, now)).transpose()?,
        to: args.to.map(|t| parse::time(&t, now)).transpose()?,
        limit: args.limit,
        order: args.latest.then_some(Order::Desc),
    };
    let events = client.events(&query).await?;
    out.emit(&events, |e| {
        if e.events.is_empty() {
            println!("No events.");
            return;
        }
        let mut t = format::Table::new(&["TIME", "TYPE", "SENDER", "", "DATA"]);
        for event in &e.events {
            t.row(vec![
                format::time(event.body.time),
                event.body.kind.clone(),
                event.sender.to_string(),
                if event.trusted { "" } else { "untrusted" }.into(),
                event.body.data.to_string(),
            ]);
        }
        t.print();
    })
}

async fn watch(client: &Client, out: Out, kind: Option<String>) -> Result<()> {
    let mut messages = client.watch(&WatchQuery { kind }).await?;
    if !out.json {
        eprintln!("Watching. Press Ctrl-C to stop.");
    }
    loop {
        let message = tokio::select! {
            message = messages.next() => message,
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        let Some(message) = message else {
            bail!("the service closed the stream");
        };
        let message = message?;
        if out.json {
            println!("{}", serde_json::to_string(&message)?);
            continue;
        }
        match &message {
            WatchMessage::Event { event } => println!(
                "{}  {}  from {}{}  {}",
                format::clock(event.received.unwrap_or(event.body.time)),
                event.body.kind,
                event.sender,
                if event.trusted { "" } else { " (untrusted)" },
                event.body.data
            ),
            WatchMessage::Decision { activity, decision } => {
                let what = activity
                    .app
                    .clone()
                    .or_else(|| activity.domain.clone())
                    .unwrap_or_else(|| "activity".into());
                if decision.allowed {
                    println!("decision  {what} is allowed");
                } else {
                    let rules: Vec<String> = decision
                        .restrictions
                        .iter()
                        .map(|r| r.rule.to_string())
                        .collect();
                    println!("decision  {what} is restricted by {}", rules.join(", "));
                }
            }
            WatchMessage::Rules => println!("rules     changed; run killjoy rules"),
        }
    }
}

async fn rules(client: &Client, out: Out) -> Result<()> {
    let rules = client.rules().await?;
    let status = client.status().await?;
    let (me, now) = (status.person, status.now);
    out.emit(&rules, |r| {
        if r.rules.is_empty() {
            println!("No rules.");
            return;
        }
        let mut t = format::Table::new(&["ID", "KIND", "NAME", "STATE", "TARGET", "RETIRING"]);
        for state in &r.rules {
            let rule = &state.rule;
            t.row(vec![
                rule.id.to_string(),
                match rule.kind {
                    RuleKind::Block => "block",
                    RuleKind::Allow => "allow",
                }
                .into(),
                if rule.name.is_empty() {
                    "-".into()
                } else {
                    rule.name.clone()
                },
                rule_state(state, &me),
                format::target(&rule.target),
                format::retire_terms(&rule.retire),
            ]);
        }
        t.print();
        for state in r.rules.iter().filter(|s| s.retired.is_none()) {
            let Some(way) = &state.way_through else {
                continue;
            };
            println!();
            println!("{} way through: {}", state.rule.id, format::way(&way.way));
            if state.in_force || state.lifted {
                for line in format::way_state(way, &state.rule.id, now) {
                    println!("  {line}");
                }
            }
        }
        // Requests to the person: rules someone else made about them.
        for state in r
            .rules
            .iter()
            .filter(|s| s.awaiting_acceptance && s.retired.is_none() && s.rule.subject == me)
        {
            let rule = &state.rule;
            let from = state
                .sender
                .as_ref()
                .map_or(String::new(), |sender| format!(" (from {sender})"));
            println!();
            println!(
                "{}{from} asks you to accept {}{}:",
                rule.owner,
                rule.id,
                if rule.name.is_empty() {
                    String::new()
                } else {
                    format!(" \"{}\"", rule.name)
                }
            );
            println!("  {}", format::rule(rule));
            println!(
                "  It applies to you only once you accept, and then only {} can retire it.",
                rule.owner
            );
            println!("  Accept with: killjoy rule accept {}", rule.id);
        }
        for state in &r.rules {
            for p in &state.retiring {
                let when = match (p.at, p.needs_approval) {
                    (Some(at), false) => format!("at {}", format::time(at)),
                    (Some(at), true) => {
                        format!("at {} at the earliest, once approved", format::time(at))
                    }
                    (None, true) => "once approved".into(),
                    (None, false) => "once the relay accepts the request".into(),
                };
                println!(
                    "{} retires {when} (cancel with: killjoy retirement cancel {})",
                    state.rule.id, p.event
                );
            }
        }
    })
}

fn rule_state(state: &RuleState, me: &PersonId) -> String {
    let mut text = if let Some(at) = state.retired {
        format!("retired {}", format::time(at))
    } else if state.awaiting_acceptance && &state.rule.subject == me {
        "waiting for you to accept".into()
    } else if state.awaiting_acceptance {
        format!("waiting for {} to accept", state.rule.subject)
    } else if state.rule.kind == RuleKind::Allow {
        if state.wins_against.is_empty() {
            "standing".into()
        } else {
            let ids: Vec<String> = state.wins_against.iter().map(ToString::to_string).collect();
            format!("wins against {}", ids.join(", "))
        }
    } else if state.lifted {
        match state.lifted_until {
            Some(until) => format!("lifted until {}", format::time(until)),
            None => "lifted".into(),
        }
    } else if state.in_force {
        "in force".into()
    } else {
        "not in force".into()
    };
    if state.unreadable {
        text.push_str(" (unreadable: applied as a plain block)");
    }
    if state.received.is_none() {
        text.push_str(" (not yet sent)");
    }
    text
}

async fn map(client: &Client, out: Out, op: MappingOp, args: MapArgs) -> Result<()> {
    let member = parse::matcher(&args.member)?;
    if !matches!(
        member,
        killjoy_model::Matcher::App(_)
            | killjoy_model::Matcher::Domain(_)
            | killjoy_model::Matcher::Service(_)
            | killjoy_model::Matcher::Section { .. }
    ) {
        bail!("a mapping's member is app:…, domain:…, service:… or section:…");
    }
    let label = match (args.category, args.service) {
        (Some(category), _) => Label::Category(category),
        (None, Some(service)) => Label::Service(service),
        (None, None) => bail!("give --category or --service"),
    };
    let mapping = Mapping { op, member, label };
    let text = upper_first(&format::mapping(&mapping));
    let recorded = client.change_mapping(&mapping).await?;
    out.emit(&recorded, |r| println!("{text} (event {}).", r.event))
}

fn print_decision(d: &Decision) {
    let a = &d.activity;
    let mut what = a
        .app
        .clone()
        .or_else(|| a.domain.clone())
        .unwrap_or_else(|| "this".into());
    let labels: Vec<String> = [
        a.service.as_ref().map(|s| format!("service {s}")),
        a.category.as_ref().map(|c| format!("category {c}")),
        a.section.as_ref().map(|s| format!("section {s}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !labels.is_empty() {
        what = format!("{what} ({})", labels.join(", "));
    }
    if d.allowed {
        println!("{what} is allowed.");
        return;
    }
    println!("{what} is restricted:");
    for r in &d.restrictions {
        println!("  {}  {}", r.rule, format::actions(&r.action));
    }
}

fn parse_client_kind(raw: &str) -> Result<ClientKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "device" => Ok(ClientKind::Device),
        "app" => Ok(ClientKind::App),
        "agent" => Ok(ClientKind::Agent),
        other => bail!("unknown --kind {other:?}: use device, app or agent"),
    }
}

fn parse_stream_class(raw: &str) -> Result<StreamClass> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "summary" => Ok(StreamClass::Summary),
        "rules" => Ok(StreamClass::Rules),
        "state" => Ok(StreamClass::State),
        "detail" => Ok(StreamClass::Detail),
        "ext" => Ok(StreamClass::Ext),
        other => bail!("unknown stream class {other:?}: use summary, rules, state, detail or ext"),
    }
}

fn stream_class_name(class: StreamClass) -> &'static str {
    match class {
        StreamClass::Summary => "summary",
        StreamClass::Rules => "rules",
        StreamClass::State => "state",
        StreamClass::Detail => "detail",
        StreamClass::Ext => "ext",
    }
}

fn parse_rule_caps(specs: &[String]) -> Result<Option<RuleCaps>> {
    if specs.is_empty() {
        return Ok(None);
    }
    let mut caps = RuleCaps::default();
    for raw in specs {
        let item = raw.trim().to_ascii_lowercase();
        if item.is_empty() {
            continue;
        }
        if item == "add-block" {
            caps.add_block = Some(AddBlockCap {
                max_retire_ms: None,
            });
        } else if let Some(dur) = item.strip_prefix("add-block:") {
            let ms = parse::duration_ms(dur)?;
            caps.add_block = Some(AddBlockCap {
                max_retire_ms: Some(ms),
            });
        } else if item == "add-allow" {
            caps.add_allow = true;
        } else if item == "retire" {
            caps.retire = true;
        } else {
            bail!(
                "unknown --rule-cap {raw:?}: use add-block:<duration> (e.g. add-block:24h), add-block, add-allow or retire"
            );
        }
    }
    Ok(Some(caps))
}

async fn pair_accept(client: &Client, out: Out, args: PairAcceptArgs) -> Result<()> {
    let has_grant_flags = !args.read.is_empty()
        || !args.write.is_empty()
        || !args.rule_cap.is_empty()
        || args.expires.is_some();
    let explicit_kind = args.kind.as_deref().map(parse_client_kind).transpose()?;
    if explicit_kind == Some(ClientKind::Device) && has_grant_flags {
        bail!("device grants always have full access; omit --read/--write/--rule-cap/--expires for devices");
    }
    if explicit_kind.is_none() && has_grant_flags {
        bail!("specify --kind app or --kind agent when setting --read, --write, --rule-cap or --expires");
    }

    // Inspect the waiting pairing request so we can show the client's claimed
    // kind and name before admitting it.
    let preview = client
        .inspect_pairing(&InspectPairing {
            code: args.code.clone(),
        })
        .await?;

    let kind = explicit_kind.unwrap_or(ClientKind::Device);
    if kind != preview.kind {
        bail!(
            "pairing request claims kind {:?} ({:?}), not {:?}; pass --kind {} if you intend to admit it",
            preview.kind,
            preview.name,
            kind,
            format!("{:?}", preview.kind).to_lowercase()
        );
    }

    let grant = if kind == ClientKind::Device {
        None
    } else {
        let read: Vec<StreamClass> = args
            .read
            .iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| parse_stream_class(s))
            .collect::<Result<_>>()?;
        let write: Vec<StreamClass> = args
            .write
            .iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| parse_stream_class(s))
            .collect::<Result<_>>()?;
        let rules = parse_rule_caps(&args.rule_cap)?;
        let expires_at = match &args.expires {
            Some(dur) => {
                let ms = i64::try_from(parse::duration_ms(dur)?).context("duration too long")?;
                let now = client.status().await?.now;
                Some(now.plus(ms))
            }
            None => None,
        };
        Some(GrantSpec {
            read,
            write,
            rules,
            expires_at,
        })
    };

    if !out.json || !args.yes {
        let mut stderr = std::io::stderr();
        let kind_str = format!("{:?}", preview.kind).to_lowercase();
        writeln!(
            stderr,
            "Pairing request from {kind_str} {:?} ({}):",
            preview.name, preview.client
        )?;
        match &grant {
            None => {
                writeln!(
                    stderr,
                    "  Grant: full device access (read & write all streams, add/retire rules, issue grants, never expires)"
                )?;
            }
            Some(spec) => {
                let read_str = if spec.read.is_empty() {
                    "none".to_owned()
                } else {
                    spec.read
                        .iter()
                        .map(|c| stream_class_name(*c))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let mut write_classes = spec.write.clone();
                if !write_classes.contains(&StreamClass::Ext) {
                    write_classes.push(StreamClass::Ext);
                }
                if spec
                    .rules
                    .as_ref()
                    .is_some_and(|r| r.add_block.is_some() || r.add_allow || r.retire)
                    && !write_classes.contains(&StreamClass::Rules)
                {
                    write_classes.push(StreamClass::Rules);
                }
                let write_str = write_classes
                    .iter()
                    .map(|c| match c {
                        StreamClass::Ext => "ext (own)",
                        other => stream_class_name(*other),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let rules_str = format_rule_caps(spec.rules.as_ref());
                let exp_str = spec
                    .expires_at
                    .map(format::time)
                    .unwrap_or_else(|| "never".into());
                writeln!(stderr, "  Kind:    {kind_str}")?;
                writeln!(stderr, "  Read:    {read_str}")?;
                writeln!(stderr, "  Write:   {write_str}")?;
                writeln!(stderr, "  Rules:   {rules_str}")?;
                writeln!(stderr, "  Expires: {exp_str}")?;
            }
        }
        if !args.yes {
            write!(stderr, "Admit this {kind_str}? [y/N] ")?;
            stderr.flush()?;
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line)?;
            let answer = line.trim().to_ascii_lowercase();
            if answer != "y" && answer != "yes" {
                bail!("cancelled");
            }
        }
    }

    let accepted = client
        .accept_pairing(&AcceptPairing {
            code: args.code,
            kind: Some(kind),
            grant,
        })
        .await?;
    out.emit(&accepted, |a| {
        println!("Admitted {} ({}).", a.name, a.device);
    })
}

fn format_rule_caps(caps: Option<&RuleCaps>) -> String {
    let Some(caps) = caps else {
        return "none".into();
    };
    let mut parts = Vec::new();
    if let Some(block) = &caps.add_block {
        match block.max_retire_ms {
            Some(ms) => parts.push(format!("add-block<={}", format::duration_ms(ms))),
            None => parts.push("add-block".into()),
        }
    }
    if caps.add_allow {
        parts.push("add-allow".into());
    }
    if caps.retire {
        parts.push("retire".into());
    }
    if parts.is_empty() {
        "none".into()
    } else {
        parts.join(", ")
    }
}

fn format_device_grant(device: &DeviceInfo) -> String {
    if !device.valid {
        return "revoked".into();
    }
    let Some(grant) = &device.grant else {
        return "valid".into();
    };
    if device.kind == ClientKind::Device && grant.issue {
        return "valid (full)".into();
    }
    let mut parts = Vec::new();
    if !grant.read.is_empty() {
        let r = grant
            .read
            .iter()
            .map(|c| stream_class_name(*c))
            .collect::<Vec<_>>()
            .join(",");
        parts.push(format!("read:{r}"));
    }
    if !grant.write.is_empty() {
        let w = grant
            .write
            .iter()
            .map(|c| stream_class_name(*c))
            .collect::<Vec<_>>()
            .join(",");
        parts.push(format!("write:{w}"));
    }
    if grant.rules.is_some() {
        parts.push(format_rule_caps(grant.rules.as_ref()));
    }
    if let Some(exp) = grant.expires_at {
        parts.push(format!("exp {}", format::time(exp)));
    }
    if parts.is_empty() {
        "valid".into()
    } else {
        format!("valid ({})", parts.join("; "))
    }
}

async fn proposals(client: &Client, out: Out) -> Result<()> {
    let list = client.proposals().await?;
    out.emit(&list, |p| {
        if p.proposals.is_empty() {
            println!("No open proposals.");
            return;
        }
        let mut t = format::Table::new(&["EVENT", "FROM", "PROPOSAL", "REASON", "TIME"]);
        for item in &p.proposals {
            let from = match (&item.sender_name, item.sender_kind) {
                (Some(name), Some(kind)) => {
                    format!("{name} ({})", format!("{kind:?}").to_lowercase())
                }
                (Some(name), None) => name.clone(),
                _ => item.sender.to_string(),
            };
            let mut summary = Vec::new();
            if let Some(rule) = &item.proposal.add {
                let kind = match rule.kind {
                    RuleKind::Block => "block",
                    RuleKind::Allow => "allow",
                };
                summary.push(format!("add {kind} {}", format::target(&rule.target)));
            }
            if let Some(retire) = &item.proposal.retire {
                summary.push(format!("retire {retire}"));
            }
            if let Some(mapping) = &item.proposal.mapping {
                let effect = item
                    .mapping_effect
                    .as_ref()
                    .and_then(format::mapping_effect)
                    .unwrap_or_else(|| "changes no block".into());
                summary.push(format!("{} ({effect})", format::mapping(mapping)));
            }
            t.row(vec![
                item.event.to_string(),
                from,
                summary.join("; "),
                if item.proposal.reason.is_empty() {
                    "-".into()
                } else {
                    item.proposal.reason.clone()
                },
                format::time(item.received.unwrap_or(item.time)),
            ]);
        }
        t.print();
    })
}

async fn proposal_accept(client: &Client, out: Out, event: String) -> Result<()> {
    let event = EventId::parse(event)?;
    let accepted = client.accept_proposal(&event).await?;
    out.emit(&accepted, |a| {
        println!("Accepted proposal {}.", a.proposal);
        if let Some(added) = &a.added {
            print_added(added, false);
        }
        if let Some(retired) = &a.retired {
            match (retired.at, retired.needs_approval) {
                (Some(at), false) => {
                    println!("Retirement starts; stops applying at {}.", format::time(at))
                }
                (Some(at), true) => println!(
                    "Retirement starts; stops applying at {} at the earliest, once approved.",
                    format::time(at)
                ),
                (None, _) => println!("Retirement starts; stops applying once approved."),
            }
            println!("To cancel: killjoy retirement cancel {}", retired.event);
        }
        if let Some(mapped) = &a.mapped {
            println!("Changed a category or service (event {}).", mapped.event);
        }
    })
}

async fn proposal_decline(
    client: &Client,
    out: Out,
    event: String,
    reason: Option<String>,
) -> Result<()> {
    let event = EventId::parse(event)?;
    let recorded = client
        .decline_proposal(&event, &DeclineProposal { reason })
        .await?;
    out.emit(&recorded, |_| println!("Declined proposal {event}."))
}

fn upper_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(clock: ClockStatus, account: bool) -> Status {
        let fake: Status = serde_json::from_value(serde_json::json!({
            "version": "0", "model_version": 1, "device": "c_aaaaaaaaaaaaaaaaaaaaaaaaaa",
            "device_name": "phone", "person": "p_aaaaaaaaaaaaaaaaaaaaaaaaaa",
            "capabilities": {"platform": "linux", "observe": [], "enforce": []},
            "now": 0, "clock_offset_ms": 0, "outbox": 0,
        }))
        .unwrap();
        Status {
            clock,
            account: account.then(|| AccountStatus {
                account: killjoy_model::AccountId::new_unchecked("a_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
                relay: "https://relay.example".into(),
                connected: true,
                last_heard: None,
                revoked: false,
            }),
            ..fake
        }
    }

    #[test]
    fn the_clock_in_words() {
        let behind = ClockStatus {
            ahead_ms: 90 * TimeMs::MINUTE,
            ..ClockStatus::default()
        };
        let (words, advice) = clock_words(&status(behind.clone(), false));
        assert_eq!(
            words,
            "1h 30m behind this device's clock; nothing corrects it"
        );
        assert!(advice
            .unwrap()
            .contains("killjoy time-relay <relay address>"));

        let kept = ClockStatus {
            corrected: true,
            time_relay: Some("https://relay.example".into()),
            ..behind
        };
        let (words, advice) = clock_words(&status(kept.clone(), false));
        assert_eq!(
            words,
            "1h 30m behind this device's clock; kept right by asking https://relay.example the time"
        );
        assert_eq!(advice, None);

        let account = ClockStatus {
            ahead_ms: -5 * TimeMs::SECOND,
            time_relay: None,
            ..kept
        };
        let (words, advice) = clock_words(&status(account.clone(), false));
        assert_eq!(
            words,
            "5s ahead of this device's clock; kept right by the time this device gets from the network"
        );
        assert_eq!(advice, None);
        let (words, _) = clock_words(&status(account, true));
        assert_eq!(
            words,
            "5s ahead of this device's clock; the account's relay keeps it right"
        );
    }
}
