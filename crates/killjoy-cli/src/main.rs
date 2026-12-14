//! `killjoy`: the command line client of the local API, and `killjoy mcp`, the MCP
//! server for agents. See `docs/local-api.md`.

mod agent;
mod browser;
mod commands;
mod format;
mod guard;
mod mcp;
mod native_host;
mod open;
mod parse;
#[cfg_attr(target_os = "macos", path = "mac_service.rs")]
mod service;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "killjoy",
    version,
    about = "Killjoy screen time: status, usage, rules and the MCP server"
)]
pub struct Cli {
    /// The local API socket. Defaults to $KILLJOY_SOCKET, then
    /// $XDG_RUNTIME_DIR/killjoy/killjoy.sock, then on Mac to
    /// ~/Library/Application Support/Killjoy/run/killjoy.sock.
    #[arg(long, global = true, value_name = "PATH")]
    pub socket: Option<PathBuf>,
    /// Print the raw JSON response instead of text.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// The service's state: device, account, relay connection, clock, outbox.
    Status,
    /// Sign in, manage sign-in on this account, or create an account on a relay.
    Account {
        #[command(subcommand)]
        command: AccountCommand,
    },
    /// Add this device to an account, or admit another device.
    Pair {
        #[command(subcommand)]
        command: PairCommand,
    },
    /// Add another person to the account.
    Person {
        #[command(subcommand)]
        command: PersonCommand,
    },
    /// The account's devices, apps and agents.
    Devices,
    /// While this device has no account, ask a relay the time so that time
    /// the device is off isn't lost; `off` stops. Only the time is asked.
    TimeRelay {
        /// The relay's address, such as https://relay.example.net, or `off`.
        relay: String,
    },
    /// Revoke a device, app or agent of the account, or give up a lost
    /// device's missing rules.
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },
    /// Time spent, grouped (default today, by category); `usage detail` lists intervals.
    #[command(args_conflicts_with_subcommands = true)]
    Usage {
        #[command(subcommand)]
        command: Option<UsageCommand>,
        #[command(flatten)]
        range: Range,
        /// Group by category, service, app, domain, section or device.
        #[arg(long, default_value = "category")]
        by: String,
        /// Only time the person was active (not idle with sound playing,
        /// not time with no presence report).
        #[arg(long)]
        active: bool,
    },
    /// Stored events, decoded.
    Events(EventsArgs),
    /// Add an event.
    Event {
        #[command(subcommand)]
        command: EventCommand,
    },
    /// Follow events, decisions and rule changes as they happen.
    Watch {
        /// Only events of this type; a trailing * matches a prefix.
        #[arg(long = "type")]
        kind: Option<String>,
    },
    /// Every rule and its state.
    Rules,
    /// Add a raw rule or retire one.
    Rule {
        #[command(subcommand)]
        command: RuleCommand,
    },
    /// Cancel a pending retirement.
    Retirement {
        #[command(subcommand)]
        command: RetirementCommand,
    },
    /// Devices this one is missing rules from, and releases of their
    /// missing rules.
    Releases,
    /// Cancel a release of a device's missing rules during its week.
    Release {
        #[command(subcommand)]
        command: ReleaseCommand,
    },
    /// Daily limit: no more than this much of the target per day, across devices.
    Limit(LimitArgs),
    /// Bedtime: lock the device apart from an allowlist on a schedule.
    Bedtime(BedtimeArgs),
    /// Focus session: block the target for a while from now.
    Focus(FocusArgs),
    /// Break the loop: restrict the target after too many opens in a short time.
    Loop(LoopArgs),
    /// Earn it: a daily limit that lifts once something has been earned.
    Earn(EarnArgs),
    /// Lock now: lock the device apart from an allowlist for a while.
    Lock(LockArgs),
    /// Put an app, domain or service under a category or service, or take it out.
    Map {
        #[command(subcommand)]
        command: MapCommand,
    },
    /// What would happen to this app or site right now.
    Decide {
        #[arg(long)]
        app: Option<String>,
        #[arg(long)]
        domain: Option<String>,
    },
    /// Record that something happened on this device, such as a task done.
    /// Uses of a way through go through `killjoy rule pass|ask|claim`.
    Attest {
        /// `task`, `approval`, `payment`, or anything a rule names.
        kind: String,
        #[arg(long)]
        subject: Option<String>,
        #[arg(long)]
        value: Option<f64>,
        #[arg(long)]
        detail: Option<String>,
    },
    /// Install, remove or check the login service that runs killjoyd.
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Install, inspect, recover or remove the root Linux guard (killjoy-guard).
    Guard {
        #[command(subcommand)]
        command: GuardCommand,
    },
    /// Open the dashboard in the browser, signed in with the loopback token.
    Open {
        /// Only print the URL.
        #[arg(long)]
        print: bool,
    },
    /// Run the MCP server on stdin and stdout.
    Mcp {
        /// The longest retirement delay of a block an agent may add, in hours
        /// (local killjoyd mode only).
        #[arg(long, default_value_t = 24)]
        max_retire_hours: u64,
        /// Run in paired agent-identity mode using `<DIR>/agent.json` (created by
        /// `killjoy agent pair`) instead of talking to local killjoyd.
        #[arg(long, value_name = "DIR")]
        agent: Option<PathBuf>,
    },
    /// Pair or inspect a standalone agent identity (for `killjoy mcp --agent`).
    Agent {
        #[command(subcommand)]
        command: AgentCommand,
    },
    /// Request, list, grant or decline approval unlocks.
    Unlock {
        #[command(subcommand)]
        command: UnlockCommand,
    },
    /// Manage reusable places (geographic circles and Wi-Fi networks).
    Place {
        #[command(subcommand)]
        command: PlaceCommand,
    },
    /// Show this device's live context, location fixes, and matched places.
    Context,
    /// Run the browser native messaging host on stdin and stdout.
    NativeHost {
        /// Override the browser app identity instead of reading the parent process.
        #[arg(long)]
        browser: Option<String>,
        /// Extra positional arguments passed by Chromium/Firefox when spawning the host.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _browser_args: Vec<String>,
    },
    /// Install, remove or inspect browser native messaging host manifests.
    Browser {
        #[command(subcommand)]
        command: BrowserCommand,
    },
    /// Open proposals from agents or other people waiting for confirmation.
    Proposals,
    /// Accept or decline a proposal.
    Proposal {
        #[command(subcommand)]
        command: ProposalCommand,
    },
}

#[cfg(target_os = "macos")]
#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Ask to run the bundled killjoyd at login.
    Install,
    /// Stop the agent and remove it from login. Data is kept.
    Uninstall,
    /// Check the login agent and the local API separately.
    Status,
}

#[cfg(not(target_os = "macos"))]
#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Write the systemd user unit for killjoyd, then enable and start it.
    Install {
        /// The killjoyd to run. Default: the one next to this killjoy, or on PATH.
        #[arg(long, value_name = "PATH")]
        killjoyd: Option<PathBuf>,
        /// Where to write killjoyd.service. Default ~/.config/systemd/user.
        #[arg(long, value_name = "DIR")]
        unit_dir: Option<PathBuf>,
        /// Only write the unit; don't run systemctl.
        #[arg(long)]
        no_systemctl: bool,
    },
    /// Stop and disable the service and remove its unit. Data is kept.
    Uninstall {
        #[arg(long, value_name = "DIR")]
        unit_dir: Option<PathBuf>,
        /// Only remove the unit; don't run systemctl.
        #[arg(long)]
        no_systemctl: bool,
    },
    /// Whether the unit is installed, enabled and running, and whether the
    /// service answers on its socket.
    Status {
        #[arg(long, value_name = "DIR")]
        unit_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum GuardCommand {
    /// Install or upgrade killjoy-guard (requires root).
    Install {
        /// User uid(s) to manage. Defaults to $SUDO_UID or your current uid.
        #[arg(long = "user", value_name = "UID")]
        users: Vec<u32>,
        /// Host(s) always reachable during lock-outs (e.g. the relay).
        /// Defaults to the relay configured in killjoyd, if any.
        #[arg(long = "allow", value_name = "HOST")]
        allow: Vec<String>,
        /// Install under this root directory instead of /.
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Path to the killjoy-guard binary.
        #[arg(long, value_name = "PATH")]
        guard_bin: Option<PathBuf>,
    },
    /// Show what the guard is holding for you and why (works without killjoyd).
    Status {
        /// The guard's Unix socket. Defaults to /run/killjoy-guard/guard.sock.
        #[arg(long, value_name = "PATH")]
        guard_socket: Option<PathBuf>,
        /// Path to the killjoy-guard binary.
        #[arg(long, value_name = "PATH")]
        guard_bin: Option<PathBuf>,
    },
    /// Lift the guard's own lock-outs after a genuine fault (requires root;
    /// leases inside their hold stay in force, and recovery is recorded).
    Recover {
        /// The user uid to recover. Defaults to $SUDO_UID.
        #[arg(long, value_name = "UID")]
        user: Option<u32>,
        /// How many minutes to suspend the guard's own lock-out (max 240).
        #[arg(long, default_value_t = 60)]
        minutes: u32,
        /// The guard's Unix socket. Defaults to /run/killjoy-guard/guard.sock.
        #[arg(long, value_name = "PATH")]
        guard_socket: Option<PathBuf>,
        /// Path to the killjoy-guard binary.
        #[arg(long, value_name = "PATH")]
        guard_bin: Option<PathBuf>,
    },
    /// Request or finish removing killjoy-guard after its uninstall delay (requires root; recorded).
    Uninstall {
        /// Call off a pending uninstall.
        #[arg(long)]
        cancel: bool,
        /// The guard's Unix socket. Defaults to /run/killjoy-guard/guard.sock.
        #[arg(long, value_name = "PATH")]
        guard_socket: Option<PathBuf>,
        /// Remove files under this root directory instead of /.
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Path to the killjoy-guard binary.
        #[arg(long, value_name = "PATH")]
        guard_bin: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AccountCommand {
    /// Whether this device has an account and a sign-in attached.
    Status,
    /// Sign in on a device with no account: joins an existing account or makes a new one.
    SignIn {
        /// Override the accounts service URL (default https://accounts.killjoy.day).
        #[arg(long, value_name = "URL")]
        accounts: Option<String>,
        /// Name for this device on the account. Defaults to the service's device name.
        #[arg(long)]
        device_name: Option<String>,
        /// Create a new account instead of joining an existing one.
        #[arg(long)]
        new: bool,
        /// Print the link URL without trying to open a browser.
        #[arg(long)]
        no_open: bool,
    },
    /// Attach a sign-in to this device's existing account.
    Attach {
        /// Override the accounts service URL (default https://accounts.killjoy.day).
        #[arg(long, value_name = "URL")]
        accounts: Option<String>,
        /// Print the link URL without trying to open a browser.
        #[arg(long)]
        no_open: bool,
    },
    /// Detach sign-in from this account by revoking its keeper and rotating stream keys.
    Detach,
    /// Stop waiting for a sign-in link started on this device.
    Cancel,
    /// Create an account directly on a relay with a signup token.
    Create {
        #[arg(long)]
        relay: String,
        #[arg(long)]
        signup_token: String,
        #[arg(long)]
        device_name: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum PairCommand {
    /// On a new device: show a code, then wait for another device to accept it.
    Start {
        #[arg(long)]
        relay: String,
        #[arg(long)]
        device_name: String,
    },
    /// On a device already on the account: admit the device, app or agent showing this code.
    Accept(PairAcceptArgs),
    /// On a new person's first device: answer the invitation code from
    /// `killjoy person invite`, then wait for the inviting device to admit it.
    Join {
        code: String,
        #[arg(long)]
        relay: String,
        #[arg(long)]
        device_name: String,
    },
    /// On the new device: stop waiting for the pairing or invitation it
    /// started, so another can start (say, against the right relay).
    Cancel,
}

#[derive(Debug, Subcommand)]
pub enum PersonCommand {
    /// On a root device: show a code to give the new person.
    Invite,
    /// On the root device that made the invitation, once the new person has
    /// run `killjoy pair join`: admit their device as a new person.
    Admit { code: String },
}

#[derive(Debug, Args)]
pub struct PairAcceptArgs {
    pub code: String,
    /// Client kind to admit: device (default), app or agent.
    #[arg(long)]
    pub kind: Option<String>,
    /// Stream classes the app or agent may read (comma-separated: summary,rules,state,detail,ext).
    #[arg(long, value_delimiter = ',')]
    pub read: Vec<String>,
    /// Stream classes the app or agent may write (comma-separated: ext,rules).
    #[arg(long, value_delimiter = ',')]
    pub write: Vec<String>,
    /// Rule capabilities for an app or agent (repeatable or comma-separated:
    /// add-block:24h, add-block, add-allow, retire).
    #[arg(long = "rule-cap", value_delimiter = ',')]
    pub rule_cap: Vec<String>,
    /// Grant lifetime from now, such as 30d or 24h (apps and agents only).
    #[arg(long, value_name = "DURATION")]
    pub expires: Option<String>,
    /// Skip the confirmation prompt.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum ProposalCommand {
    /// Perform the proposed rule add and/or retirement with this device's rights.
    Accept { event: String },
    /// Decline the proposal and record the decision.
    Decline {
        event: String,
        /// Optional reason recorded with the decline.
        #[arg(long)]
        reason: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum DeviceCommand {
    /// Revoke a client: the relay stops accepting it at once, and every
    /// stream key is rotated so it can't read anything new.
    Revoke { id: String },
    /// Give up a lost device's rules that this account's devices are
    /// missing, which block everything until then. Revokes the device if it
    /// isn't revoked yet. Takes effect a week after the relay receives it;
    /// the rules of it that reach no device by then are lost.
    Release {
        id: String,
        /// Skip the confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ReleaseCommand {
    /// Cancel a release during its week, by its event id.
    Cancel { event: String },
}

#[derive(Debug, Args)]
pub struct Range {
    /// Start: now, today, yesterday, -2h, HH:MM, YYYY-MM-DD or YYYY-MM-DD HH:MM.
    /// Defaults to the start of today.
    #[arg(long, allow_hyphen_values = true)]
    pub from: Option<String>,
    /// End, in the same forms. Defaults to now.
    #[arg(long, allow_hyphen_values = true)]
    pub to: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum UsageCommand {
    /// Individual foreground intervals.
    Detail {
        #[command(flatten)]
        range: Range,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        app: Option<String>,
        #[arg(long)]
        service: Option<String>,
        #[arg(long)]
        category: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        /// Only time the person was active.
        #[arg(long)]
        active: bool,
        /// Join stretches of the same activity that touch, such as an
        /// interval split at the hour.
        #[arg(long)]
        flood: bool,
    },
}

#[derive(Debug, Args)]
pub struct EventsArgs {
    /// Only this type; a trailing * matches a prefix, as in app.focus/*.
    #[arg(long = "type")]
    pub kind: Option<String>,
    /// summary, rules, state, detail or ext.
    #[arg(long = "class")]
    pub stream_class: Option<String>,
    /// Only events from this client.
    #[arg(long)]
    pub sender: Option<String>,
    /// Events whose time is at or after this (same forms as `usage --from`).
    #[arg(long, allow_hyphen_values = true)]
    pub from: Option<String>,
    /// Events whose time is before this.
    #[arg(long, allow_hyphen_values = true)]
    pub to: Option<String>,
    /// At most this many (default 100, at most 1000).
    #[arg(long)]
    pub limit: Option<u32>,
    /// Newest first.
    #[arg(long)]
    pub latest: bool,
}

#[derive(Debug, Subcommand)]
pub enum EventCommand {
    /// Add an app.<name>/<event> event to this client's ext stream.
    Add {
        #[arg(value_name = "TYPE")]
        kind: String,
        /// The event's data, as JSON.
        #[arg(long, default_value = "{}")]
        data: String,
        /// When it happened. Defaults to now.
        #[arg(long, allow_hyphen_values = true)]
        time: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum RuleCommand {
    /// Add a rule from a JSON file, or - for stdin. `id`, `owner` and
    /// `subject` may be left out.
    Add { file: String },
    /// Ask to retire a rule. It stops applying on its own retirement terms.
    Retire { id: String },
    /// Accept a rule someone else made about you. It counts from then on,
    /// and only its owner can retire it.
    Accept { id: String },
    /// Show what a rule's limits count on this device, interval by interval.
    Explain { id: String },
    /// Show a block's way through and where it stands.
    Way { id: String },
    /// Use one of a block's passes. It opens once the relay takes it.
    Pass { id: String },
    /// Ask to open a block whose way through is to ask and wait.
    Ask { id: String },
    /// Claim time earned on this device that opens a block.
    Claim { id: String },
}

#[derive(Debug, Subcommand)]
pub enum RetirementCommand {
    /// Cancel a pending retirement, by its event id.
    Cancel { event: String },
}

#[derive(Debug, Subcommand)]
pub enum MapCommand {
    /// Put a member under a label.
    Add(MapArgs),
    /// Take a member out from under a label.
    Remove(MapArgs),
}

#[derive(Debug, Args)]
pub struct MapArgs {
    /// app:…, domain:… or service:….
    pub member: String,
    /// The category to put it under.
    #[arg(long, conflicts_with = "service", required_unless_present = "service")]
    pub category: Option<String>,
    /// The service to put it under.
    #[arg(long)]
    pub service: Option<String>,
}

/// What a rule applies to.
#[derive(Debug, Args)]
pub struct TargetArgs {
    /// category:…, service:…, app:…, domain:…, section:service/section or
    /// device:…. Repeat for several.
    #[arg(long = "target", value_name = "MATCHER")]
    pub any: Vec<String>,
    /// Everything except these (repeatable). Instead of --target.
    #[arg(long, value_name = "MATCHER", conflicts_with = "any")]
    pub all_except: Vec<String>,
    /// Everything. Instead of --target.
    #[arg(long, conflicts_with_all = ["any", "all_except"])]
    pub everything: bool,
}

/// What every template takes.
#[derive(Debug, Args)]
pub struct TermsArgs {
    /// How long a retirement takes to apply, such as 24h or 0s. Defaults to
    /// 24h for limit, bedtime, loop and earn; focus sessions and locks can't
    /// be retired before they end whatever this says.
    #[arg(long, value_name = "DURATION")]
    pub retire_delay: Option<String>,
    /// A name for the rule, shown in listings and notices.
    #[arg(long)]
    pub name: Option<String>,
    /// The rule's time zone: an IANA name, or `device` (the default).
    #[arg(long)]
    pub zone: Option<String>,
    /// When the rule's day starts, HH:MM. Default 04:00.
    #[arg(long, value_name = "HH:MM")]
    pub day_resets: Option<String>,
}

#[derive(Debug, Args)]
pub struct LimitArgs {
    #[command(flatten)]
    pub target: TargetArgs,
    /// The daily allowance, such as 45m.
    #[arg(long, value_name = "DURATION")]
    pub per_day: String,
    /// What to do once it is used up, in order of preference (repeatable):
    /// block, block-close, wait:30s, slow:150, grayscale, inform, ….
    #[arg(long)]
    pub action: Vec<String>,
    #[command(flatten)]
    pub terms: TermsArgs,
}

#[derive(Debug, Args)]
pub struct BedtimeArgs {
    /// HH:MM.
    #[arg(long)]
    pub start: String,
    /// HH:MM. Before the start means the next morning.
    #[arg(long)]
    pub end: String,
    /// mon,tue,…, 1-7 list, weekdays or weekends. Default every day.
    #[arg(long)]
    pub days: Option<String>,
    /// Still usable during bedtime (repeatable), such as app:dialer.
    #[arg(long, value_name = "MATCHER")]
    pub allow: Vec<String>,
    #[command(flatten)]
    pub terms: TermsArgs,
}

#[derive(Debug, Args)]
pub struct FocusArgs {
    #[command(flatten)]
    pub target: TargetArgs,
    /// How long, such as 90m.
    #[arg(long = "for", value_name = "DURATION")]
    pub duration: String,
    /// When it starts. Default now.
    #[arg(long, allow_hyphen_values = true)]
    pub from: Option<String>,
    #[command(flatten)]
    pub terms: TermsArgs,
}

#[derive(Debug, Args)]
pub struct LoopArgs {
    #[command(flatten)]
    pub target: TargetArgs,
    /// This many opens…
    #[arg(long)]
    pub opens: u32,
    /// …within this long, such as 10m.
    #[arg(long, value_name = "DURATION")]
    pub within: String,
    /// What to do then (repeatable). Default block.
    #[arg(long)]
    pub action: Vec<String>,
    #[command(flatten)]
    pub terms: TermsArgs,
}

#[derive(Debug, Args)]
pub struct EarnArgs {
    #[command(flatten)]
    pub target: TargetArgs,
    /// The daily allowance before anything is earned, such as 30m.
    #[arg(long, value_name = "DURATION")]
    pub per_day: String,
    /// The event type that earns it, such as app.focus/session.
    #[arg(long, value_name = "TYPE")]
    pub earned_type: String,
    /// Sum this field of the events' data. Default: count the events.
    #[arg(long)]
    pub earned_field: Option<String>,
    /// Only events from this client count.
    #[arg(long)]
    pub earned_from: Option<String>,
    /// How much must be earned today.
    #[arg(long)]
    pub at_least: f64,
    /// How long the limit lifts once earned, such as 30m.
    #[arg(long, value_name = "DURATION")]
    pub grants: String,
    #[command(flatten)]
    pub terms: TermsArgs,
}

#[derive(Debug, Args)]
pub struct LockArgs {
    /// How long, such as 2h.
    #[arg(long = "for", value_name = "DURATION")]
    pub duration: String,
    /// Still usable during the lock (repeatable), such as app:dialer.
    #[arg(long, value_name = "MATCHER")]
    pub allow: Vec<String>,
    #[command(flatten)]
    pub terms: TermsArgs,
}

#[derive(Debug, Default, Args)]
pub struct BrowserSelectArgs {
    #[arg(long)]
    pub firefox: bool,
    #[arg(long)]
    pub chromium: bool,
    #[arg(long)]
    pub chrome: bool,
    #[arg(long)]
    pub brave: bool,
    #[arg(long)]
    pub edge: bool,
    #[arg(long)]
    pub librewolf: bool,
    #[arg(long)]
    pub zen: bool,
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// Pair a new standalone agent identity with an account on a relay.
    Pair {
        /// Relay URL (e.g. https://relay.example.net).
        #[arg(long)]
        relay: String,
        /// Display name for this agent (e.g. "Claude").
        #[arg(long)]
        name: String,
        /// Where to save `agent.json`. Defaults to `$XDG_CONFIG_HOME/killjoy/agent`.
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Show the paired agent's client id, grant summary and readable streams.
    Status {
        /// Directory holding `agent.json`. Defaults to `$XDG_CONFIG_HOME/killjoy/agent`.
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum UnlockCommand {
    /// Ask the rule's approver for a temporary unlock.
    Request {
        /// The rule id (`r_…`).
        rule: String,
        /// Optional short note for the approver (at most 500 characters).
        #[arg(long)]
        note: Option<String>,
        /// How long the request stays open (e.g. `30m`, `1h`). Default 1h.
        #[arg(long)]
        expires_in: Option<String>,
    },
    /// List unlock requests visible on this device.
    List {
        /// Filter by status (`open`, `pending_sync`, `granted`, `declined`, `expired`).
        #[arg(long)]
        status: Option<String>,
        /// Only show requests this device/person is permitted to answer.
        #[arg(long)]
        for_me: bool,
        /// Only show requests for this rule (`r_…`).
        #[arg(long)]
        rule: Option<String>,
    },
    /// Grant an open unlock request (`core/unlock_answer`).
    Grant {
        /// The unlock request event id (`e_…`).
        event: String,
        /// Optional short note for the requester.
        #[arg(long)]
        note: Option<String>,
    },
    /// Decline an open unlock request (`core/unlock_answer`).
    Decline {
        /// The unlock request event id (`e_…`).
        event: String,
        /// Optional short note explaining why.
        #[arg(long)]
        note: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum PlaceCommand {
    /// List named places and their zones.
    List,
    /// Add a circular geographic zone (`lat`, `lon`, `radius_m`) to a place.
    AddCircle {
        name: String,
        #[arg(allow_hyphen_values = true)]
        lat: f64,
        #[arg(allow_hyphen_values = true)]
        lon: f64,
        radius_m: f64,
    },
    /// Remove a circular geographic zone from a place.
    RemoveCircle {
        name: String,
        #[arg(allow_hyphen_values = true)]
        lat: f64,
        #[arg(allow_hyphen_values = true)]
        lon: f64,
        radius_m: f64,
    },
    /// Add a Wi-Fi network (SSID) to a place.
    AddWifi { name: String, ssid: String },
    /// Remove a Wi-Fi network (SSID) from a place.
    RemoveWifi { name: String, ssid: String },
}

#[derive(Debug, Subcommand)]
pub enum BrowserCommand {
    /// Install the native messaging host manifest for one or more browsers.
    Install {
        #[command(flatten)]
        browsers: BrowserSelectArgs,
        /// Chromium extension ID for allowed_origins.
        #[arg(long)]
        extension_id: Option<String>,
        /// Firefox extension ID for allowed_extensions.
        #[arg(long)]
        firefox_extension_id: Option<String>,
        /// Absolute path to the `killjoy` binary (defaults to the current executable).
        #[arg(long)]
        host_binary: Option<PathBuf>,
        /// Write the manifest and wrapper into this directory instead of per-user browser dirs.
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
    },
    /// Remove installed native messaging host manifests.
    Uninstall {
        #[command(flatten)]
        browsers: BrowserSelectArgs,
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
    },
    /// Show whether native messaging host manifests are installed.
    Status {
        #[command(flatten)]
        browsers: BrowserSelectArgs,
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
    },
}

/// `println!` panics when stdout is a pipe whose reader has gone, as in
/// `killjoy usage | head`. The reader chose to stop: leave quietly. Anything else
/// that goes wrong while printing is still reported.
fn leave_quietly_when_the_reader_has_gone() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        // Broken pipe on Unix; "the pipe is being closed" or "the pipe has
        // been ended" on Windows.
        let closed = ["os error 32)", "os error 232)", "os error 109)"]
            .iter()
            .any(|code| message.contains(code));
        if message.starts_with("failed printing to stdout") && closed {
            std::process::exit(0);
        }
        default(info);
    }));
}

fn main() -> ExitCode {
    leave_quietly_when_the_reader_has_gone();
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("killjoy: can't start: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(commands::run(cli));
    // Reading stdin (for `killjoy mcp`) blocks a thread that can't be cancelled;
    // don't wait for it.
    runtime.shutdown_timeout(std::time::Duration::from_millis(100));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("killjoy: {e:#}");
            ExitCode::FAILURE
        }
    }
}
