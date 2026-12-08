// The local API's JSON, as `crates/killjoy-api` and `crates/killjoy-model`
// serialize it. `docs/local-api.md` is the contract.
//
// These are written by hand. `fixtures.gen.ts` is produced by a Rust test
// (`crates/killjoy-api/tests/web_types.rs`) from real values of every type, each
// assigned to the type here, so `pnpm typecheck` fails when the two drift:
// a field Rust adds is an excess property, one it drops is a missing one, and
// a renamed variant doesn't match its union.

/** Milliseconds since the Unix epoch. */
export type TimeMs = number;
export type ClientId = string;
export type PersonId = string;
export type RuleId = string;
export type EventId = string;
export type AccountId = string;
export type StreamId = string;

// ---------------------------------------------------------------------------
// Rules (killjoy_model::rule)

export type RuleKind = 'block' | 'allow';

export type Matcher =
  | { category: string }
  | { service: string }
  | { app: string }
  | { domain: string }
  | { section: { service: string; section: string } }
  | { device: ClientId }
  | { local: { device: ClientId; token: string } };

export type Target = { any: Matcher[] } | { all_except: Matcher[] };

export type Source =
  | 'target_seconds'
  | 'target_opens'
  | 'target_items'
  | {
      events: {
        type: string;
        from?: ClientId;
        from_person?: PersonId;
        field?: string;
        matching?: Record<string, string>;
      };
    };

export type Window = 'day' | 'week' | 'hour' | 'session' | { rolling_ms: number };
export type Scope = 'shared' | 'local';
export type Cmp = 'over' | 'at_least' | 'under';

export interface Aggregate {
  source: Source;
  target?: Target;
  window: Window;
  scope?: Scope;
  cmp: Cmp;
  value: number;
}

export interface Schedule {
  days?: number[];
  start: number;
  end: number;
}

export interface ContextIs {
  key: string;
  is: string;
  fail_closed?: boolean;
  max_age_ms?: number;
}

export type DeviceMatch = { client: ClientId } | { platform: string };

export interface PlaceCondition {
  name: string;
  scope?: Scope;
  max_age_ms?: number;
}

export type Condition =
  | 'always'
  | { all: Condition[] }
  | { any: Condition[] }
  | { not: Condition }
  | { aggregate: Aggregate }
  | { schedule: Schedule }
  | { between: { from: TimeMs; to: TimeMs } }
  | { context: ContextIs }
  | { device: DeviceMatch }
  | { place: PlaceCondition };

export interface Exit {
  when: Condition;
  grants_ms?: number;
  label?: string;
  url?: string;
}

export type Action =
  | { do: 'inform' }
  | { do: 'wait'; seconds: number }
  | { do: 'intent' }
  | { do: 'task'; kind: string }
  | { do: 'grayscale' }
  | { do: 'slow_network'; kbps: number }
  | { do: 'hide_section' }
  | { do: 'hold_notifications' }
  | { do: 'block'; close?: boolean }
  | { do: 'lock_out'; allow?: Matcher[]; screen_off?: boolean };

export type ActionName = Action['do'];

export interface RuleTime {
  /** `"device"` or an IANA zone. */
  zone?: string;
  /** Minute of the day. */
  day_resets?: number;
}

export type SilencePolicy = 'ignore' | 'count_as_usage' | 'enforce';

export interface Silence {
  policy?: SilencePolicy;
  after_ms?: number;
}

export interface RetireEvent {
  type: string;
  from: ClientId;
  matching?: Record<string, string>;
}

export interface RetireTerms {
  delay_ms?: number;
  not_before?: TimeMs;
  approver?: PersonId;
  or_event?: RetireEvent;
}

export interface Rule {
  id: RuleId;
  kind: RuleKind;
  owner: PersonId;
  subject: PersonId;
  name?: string;
  target: Target;
  when?: Condition;
  unless?: Exit;
  action?: Action[];
  time?: RuleTime;
  on_silence?: Silence;
  min_version?: number;
  retire?: RetireTerms;
}

/** `POST /rules`: a rule whose id, owner and subject may be left out. */
export type NewRule = Omit<Rule, 'id' | 'owner' | 'subject'> &
  Partial<Pick<Rule, 'id' | 'owner' | 'subject'>>;

// ---------------------------------------------------------------------------
// Events (killjoy_model::event)

export type StreamClass = 'summary' | 'rules' | 'state' | 'detail' | 'ext';

export interface Usage {
  seconds: number;
  app?: string;
  domain?: string;
  service?: string;
  category?: string;
  section?: string;
  title?: string;
  items?: number;
  typing?: boolean;
  media?: boolean;
}

export interface Capabilities {
  platform: string;
  observe: string[];
  enforce: string[];
}

export type MappingOp = 'add' | 'remove';
export type Label = { category: string } | { service: string };

export interface Mapping {
  op: MappingOp;
  member: Matcher;
  label: Label;
}

export interface Attestation {
  kind: string;
  subject?: string;
  value?: number;
  detail?: string;
  /** On a claim of earned time: the start of the rule-day it was earned for. */
  day?: TimeMs;
}

// ---------------------------------------------------------------------------
// Status and setup (killjoy_api::types)

export interface AccountStatus {
  account: AccountId;
  relay: string;
  connected: boolean;
  last_heard?: TimeMs;
  /** True once the relay has confirmed this device was removed from the account. */
  revoked?: boolean;
}

export interface Status {
  version: string;
  model_version: number;
  device: ClientId;
  device_name: string;
  person: PersonId;
  capabilities: Capabilities;
  zone?: string;
  now: TimeMs;
  clock_offset_ms: number;
  account?: AccountStatus;
  outbox: number;
  dropped: number;
  rejected: number;
  relay_error?: string;
  clock: ClockStatus;
}

/** How the node keeps time. Killjoy's clock never follows the device's, which can be set. */
export interface ClockStatus {
  /** How far the device's clock is ahead of Killjoy's, in ms: positive when Killjoy's time is behind. For display only. */
  ahead_ms: number;
  /** Whether something corrects Killjoy's clock: the account's relay, or with no account the time relay, or with neither the time the device itself has from the network. */
  corrected: boolean;
  /** When the time was last measured since the service started. */
  measured_at?: TimeMs;
  /** With no account, the relay asked for the time, if keeping time with one is on. */
  time_relay?: string;
}

/** `POST /clock/relay`: an address turns keeping time with a relay on, `null` turns it off. */
export interface SetTimeRelay {
  relay: string | null;
}

export interface CreateAccount {
  relay: string;
  signup_token: string;
  device_name: string;
}

export interface AccountCreated {
  account: AccountId;
  person: PersonId;
  device: ClientId;
}

export type LinkPurpose = 'join' | 'attach';

export interface AccountSignInStatus {
  has_account: boolean;
  signed_in: boolean;
  keeper?: ClientId;
  can_attach: boolean;
  attach_blocked_reason?: string;
  accounts_url: string;
  link?: AccountLinkState;
}

export interface StartAccountLink {
  purpose: LinkPurpose;
  accounts_url?: string;
  device_name?: string;
  return?: string;
}

export interface CompleteAccountLink {
  id: string;
  code: string;
}

export interface AccountLinkStarted {
  id: string;
  url: string;
  check_code?: string;
  purpose: LinkPurpose;
  expires_at: TimeMs;
}

export type AccountLinkState =
  | {
      state: 'waiting';
      id: string;
      url: string;
      check_code?: string;
      purpose: LinkPurpose;
      expires_at: TimeMs;
    }
  | {
      state: 'done';
      purpose: LinkPurpose;
      account: AccountId;
      person: PersonId;
      keeper?: ClientId;
    }
  | { state: 'failed'; reason: string }
  | { state: 'cancelled' };

export interface AccountLinkCancelled {
  id: string;
}

export interface AccountDetached {
  revoked: ClientId[];
}

export interface StartPairing {
  relay: string;
  device_name: string;
}

export interface JoinAsPerson {
  relay: string;
  code: string;
  device_name: string;
}

export interface AdmitPerson {
  code: string;
}

export interface NewEvent {
  type: string;
  time?: TimeMs;
  data: unknown;
}

export interface PairingStarted {
  code: string;
  expires_at: TimeMs;
}

export type PairingState =
  | { state: 'waiting'; code: string; expires_at: TimeMs }
  | { state: 'done'; account: AccountId; person: PersonId }
  | { state: 'failed'; reason: string };

/** `POST /pairing/cancel`. `withdrawn` is false when the relay couldn't be told. */
export interface PairingCancelled {
  code: string;
  withdrawn: boolean;
}

export interface InspectPairing {
  code: string;
}

export interface PairingPreview {
  client: ClientId;
  name: string;
  kind: ClientKind;
}

export interface GrantSpec {
  read?: StreamClass[];
  write?: StreamClass[];
  rules?: RuleCaps;
  expires_at?: TimeMs;
}

export interface AcceptPairing {
  code: string;
  kind?: ClientKind;
  grant?: GrantSpec;
}

export interface PairingAccepted {
  device: ClientId;
  name: string;
  kind?: ClientKind;
  grant?: GrantSummary;
}

export type ClientKind = 'device' | 'app' | 'agent';

export interface DeviceInfo {
  id: ClientId;
  kind: ClientKind;
  name: string;
  person: PersonId;
  this_device: boolean;
  valid: boolean;
  last_heartbeat?: TimeMs;
  capabilities?: Capabilities;
  /** What this client's grant allows. Absent on a daemon that doesn't report it. */
  grant?: GrantSummary;
}

export interface AddBlockCap {
  /** The longest retirement delay a block from this client may carry; null is no cap. */
  max_retire_ms: number | null;
}

export interface RuleCaps {
  add_block?: AddBlockCap;
  add_allow: boolean;
  retire: boolean;
}

export interface GrantSummary {
  read?: StreamClass[];
  write?: StreamClass[];
  rules?: RuleCaps;
  /** True when the client may admit and remove other clients. */
  issue?: boolean;
  expires_at?: TimeMs;
}

export interface Devices {
  devices: DeviceInfo[];
}

export interface DeviceRevoked {
  device: ClientId;
  revoked_at: TimeMs;
}

/** A device this one is missing `rules` events from, which blocks everything. */
export interface MissingRules {
  device: ClientId;
  /** Empty if nobody named it. */
  name: string;
  person: PersonId;
  /** Only a revoked device's missing rules can be given up. */
  revoked: boolean;
  /** It asked the relay to delete events it may not have. */
  pruned?: boolean;
  /** Some of its rules reached this device sealed to a key it doesn't hold. */
  unreadable?: boolean;
  /** Everything is blocked here because of it now. */
  blocking: boolean;
  /** When a release lifts the block here. */
  released_at?: TimeMs;
}

/** One `core/release`: giving up a revoked device's missing rules. */
export interface ReleaseInfo {
  event: EventId;
  device: ClientId;
  device_name: string;
  by: ClientId;
  by_name: string;
  /** When the relay received it; absent while unsent. */
  requested?: TimeMs;
  /** When it takes effect, a week after `requested`. */
  at?: TimeMs;
  /** It covers this device and this device holds the rules it names. */
  counts_here: boolean;
  cancelled?: boolean;
  can_cancel?: boolean;
}

export interface Releases {
  missing: MissingRules[];
  releases: ReleaseInfo[];
}

export interface ReleaseStarted {
  event: EventId;
  device: ClientId;
  revoked_at: TimeMs;
  at?: TimeMs;
}

// ---------------------------------------------------------------------------
// Usage and events

export type GroupBy = 'category' | 'service' | 'app' | 'domain' | 'section' | 'device';

export interface UsageGroup {
  key: string | null;
  name?: string;
  seconds: number;
}

export interface UsageSummary {
  from: TimeMs;
  to: TimeMs;
  group_by: GroupBy;
  groups: UsageGroup[];
  total_seconds: number;
}

/** Why a stretch of a foreground interval counted as use. */
export type Basis = 'active' | 'audible' | 'video' | 'unobserved';

/**
/** What was in front: an app, and the site and section it showed. */
export interface Front {
  app?: string;
  domain?: string;
  service?: string;
  category?: string;
  section?: string;
}

/**
 * One stretch of use, clipped to the query's window: a piece of a
 * `core/foreground` interval that counted, of a `core/floating` interval (a
 * mini viewer), or a `core/usage` event from before devices recorded
 * intervals (no `basis`). One interval cut by idle time gives several pieces
 * with the same `event`.
 */
export interface Interval extends Usage {
  event: EventId;
  device: ClientId;
  start: TimeMs;
  end: TimeMs;
  basis?: Basis;
  /**
   * Set when this was a floating mini viewer with something in front: what
   * was in front, whose own stretch covers the same time. Sums leave this
   * stretch out where it would count that time twice (`lib/usage.ts`).
   */
  over?: Front;
}

export interface UsageDetail {
  intervals: Interval[];
}

export interface StoredEvent {
  id: EventId;
  stream: StreamId;
  stream_class: StreamClass;
  sender: ClientId;
  seq?: number;
  received?: TimeMs;
  type: string;
  time: TimeMs;
  data: unknown;
  trusted: boolean;
}

export interface Events {
  events: StoredEvent[];
}

export interface Recorded {
  event: EventId;
}

// ---------------------------------------------------------------------------
// Watch

export interface Activity {
  app: string | null;
  domain: string | null;
  service: string | null;
  category: string | null;
  section: string | null;
  local: string | null;
}

export interface Restriction {
  rule: RuleId;
  action: Action[];
}

export interface Decision {
  allowed: boolean;
  activity: Activity;
  restrictions: Restriction[];
}

export type WatchMessage =
  | { kind: 'event'; event: StoredEvent }
  | { kind: 'decision'; activity: Activity; decision: Decision }
  | { kind: 'rules' };

// ---------------------------------------------------------------------------
// Rule state

export interface Retirement {
  event: EventId;
  requested?: TimeMs;
  at?: TimeMs;
  needs_approval?: boolean;
}

export interface DeviceContribution {
  device: ClientId;
  name?: string;
  this_device: boolean;
  value: number;
}

/** `GET /rules/{id}/explain`. */
export interface RuleExplanation {
  rule: RuleId;
  at: TimeMs;
  aggregates: AggregateExplanation[];
}

export interface AggregateExplanation {
  index: number;
  source: Source;
  limit: number;
  window_start: TimeMs;
  window_end?: TimeMs;
  value: number;
  own: number;
  contributions?: DeviceContribution[];
  counted: CountedPiece[];
  other_counted?: CountedPiece[];
}

export interface CountedPiece {
  event: EventId;
  device?: ClientId;
  start: TimeMs;
  end: TimeMs;
  items?: number;
  basis?: Basis;
  app?: string;
  domain?: string;
  service?: string;
  category?: string;
  section?: string;
}

export interface RuleProgress {
  value: number;
  limit: number;
  shared?: boolean;
  by_device?: DeviceContribution[];
}

export interface RuleState {
  rule: Rule;
  event: EventId;
  sender?: ClientId;
  received?: TimeMs;
  in_force: boolean;
  in_force_until?: TimeMs;
  next_start?: TimeMs;
  progress?: RuleProgress;
  lifted?: boolean;
  lifted_until?: TimeMs;
  retiring?: Retirement[];
  retired?: TimeMs;
  wins_against?: RuleId[];
  unreadable?: boolean;
  /**
   * Someone made this rule about another person, and no device of that
   * person has accepted it, so it doesn't count yet. Compare `rule.subject`
   * with the device's person to tell whether it waits for you or for them.
   */
  awaiting_acceptance?: boolean;
  /** When the subject's acceptance was received, for a rule that needed one. */
  accepted?: TimeMs;
  /** A block's way through, if it has one, and where it stands. */
  way_through?: WayState;
}

// ---------------------------------------------------------------------------
// Ways through

/** Who approves an unlock request: one named client, or any device of another person. */
export type Approver =
  | { kind: 'client'; client: ClientId }
  | { kind: 'person'; person: PersonId };

export type UnlockDecision = 'grant' | 'decline';

export type UnlockRequestStatus = 'pending_sync' | 'open' | 'granted' | 'declined' | 'expired';

export interface UnlockAnswerSummary {
  event: EventId;
  by: ClientId;
  by_name?: string;
  decision: UnlockDecision;
  note?: string;
  received?: TimeMs;
}

export interface UnlockRequestView {
  event: EventId;
  rule: RuleId;
  rule_name: string;
  target_summary: string;
  requester: PersonId;
  requester_device: ClientId;
  requester_device_name?: string;
  approver: Approver;
  approver_name?: string;
  approver_valid: boolean;
  condition?: string;
  opens_minutes: number;
  cap?: WayCap;
  used?: number;
  note?: string;
  requested_at: TimeMs;
  received?: TimeMs;
  expires_at: TimeMs;
  status: UnlockRequestStatus;
  answer?: UnlockAnswerSummary;
  can_answer?: boolean;
}

export interface RequestUnlock {
  note?: string;
  expires_in_ms?: number;
}

export interface UnlockRequestCreated {
  event: EventId;
  expires_at: TimeMs;
  way: WayState;
}

export interface UnlockRequestsQuery {
  status?: UnlockRequestStatus;
  for_me?: boolean;
  rule?: RuleId;
}

export interface UnlockRequests {
  requests: UnlockRequestView[];
}

export interface AnswerUnlock {
  decision: UnlockDecision;
  note?: string;
}

export interface UnlockAnswered {
  event: EventId;
  request: EventId;
  decision: UnlockDecision;
  lifted_until?: TimeMs;
}

/** How a block's way through is used. */
export type WayHow =
  | { kind: 'ask'; wait_minutes: number }
  | { kind: 'tag'; id: string }
  | { kind: 'earn'; apps?: string[]; categories?: string[]; minutes: number }
  | { kind: 'approval'; approver: Approver; condition?: string };

export interface WayCap {
  count: number;
  per: 'day' | 'week';
}

/** A way through a block, chosen when the rule was made. */
export interface WayThrough {
  how: WayHow;
  opens_minutes: number;
  /** Earned time is once a day and has none here. */
  cap?: WayCap;
}

/** Where a way through stands. */
export interface WayState {
  way: WayThrough;
  /** Uses counted against the cap in its current day or week. */
  used?: number;
  /** When a waiting ask opens the rule. */
  opens_at?: TimeMs;
  /** Earned time: seconds earned today on this device. Absent in the web app. */
  earned_seconds?: number;
  /** What waits on the relay before the rule can open. */
  waiting_for_relay?: 'ask' | 'use';
  /** Earned time: a claim reached the relay today after the day it was earned for, so it opened nothing. */
  arrived_late?: boolean;
  /** Approval way through: currently open or pending-sync request, if any. */
  open_request?: UnlockRequestView;
  /** Approval way through: most recent answer on this rule, if any. */
  last_answer?: UnlockAnswerSummary;
  /** Approval way through: whether the named approver still holds a valid grant. */
  approver_valid?: boolean;
  /** Approval way through: earliest time another request can be sent after a decline or expiry. */
  retry_after?: TimeMs;
}

export type WayUse = 'pass' | 'ask' | 'claim';

export interface WayUsed {
  event: EventId;
  way: WayState;
}

export interface Rules {
  rules: RuleState[];
}

export interface RuleAdded {
  rule: Rule;
  event: EventId;
}

export interface RuleAccepted {
  /** The `core/attestation` of kind `accept`. */
  event: EventId;
  /** The `core/rule` event it accepts. */
  rule_event: EventId;
}

export interface RetireStarted {
  event: EventId;
  at?: TimeMs;
  needs_approval: boolean;
}

// ---------------------------------------------------------------------------
// Proposals

export interface ProposalItem {
  event: EventId;
  sender: ClientId;
  sender_name?: string;
  sender_kind?: ClientKind;
  time: TimeMs;
  received?: TimeMs;
  add?: Rule;
  retire?: RuleId;
  /** Something to put under a category or service, or take out of one. */
  mapping?: Mapping;
  reason?: string;
  /** For a proposal with a `mapping`: what it would do, worked out by the device. */
  mapping_effect?: MappingEffect;
}

/** What a proposed mapping would do if a device accepted it now. */
export interface MappingEffect {
  /** The member's service as people see it now (apps and domains only). */
  service?: string;
  /** The member's category as people see it now (apps and domains only). */
  category?: string;
  /** Blocks it would bring the member under, from acceptance. */
  brings_under: NamedRule[];
  /** Blocks it would take the member out of, each after its own delay. */
  takes_out_of: NamedRule[];
}

export interface NamedRule {
  id: RuleId;
  name: string;
  delay_ms: number;
}

export interface Proposals {
  proposals: ProposalItem[];
}

export interface ProposalAccepted {
  proposal: EventId;
  event: EventId;
  added?: RuleAdded;
  retired?: RetireStarted;
  mapped?: Recorded;
  placed?: Recorded;
}

export interface DeclineProposal {
  reason?: string;
}

export type PlaceZone =
  | { kind: 'circle'; lat: number; lon: number; radius_m: number }
  | { kind: 'wifi'; ssid: string };

export interface Place {
  op: MappingOp;
  name: string;
  zone: PlaceZone;
}

export interface PlaceZoneView {
  zone: PlaceZone;
  matched: boolean;
  added_at?: TimeMs;
  removing_at?: TimeMs;
}

export interface PlaceView {
  name: string;
  zones: PlaceZoneView[];
  inside: boolean;
  rule_count: number;
}

export interface Places {
  places: PlaceView[];
}

export interface ContextEntryView {
  key: string;
  value: string;
  observed_at: TimeMs;
}

export interface LocationFixView {
  device: ClientId;
  device_name?: string;
  this_device: boolean;
  lat?: number;
  lon?: number;
  accuracy_m?: number;
  observed_at: TimeMs;
}

export interface ContextResponse {
  entries: ContextEntryView[];
  locations: LocationFixView[];
  inside_places: string[];
  needs_location: boolean;
}

export interface PlaceScope {
  name: string;
  negate?: boolean;
  scope?: Scope;
  max_age_ms?: number;
}

export interface ContextScope {
  is: string;
  negate?: boolean;
  fail_closed?: boolean;
  max_age_ms?: number;
}

export interface WhenScope {
  device?: DeviceMatch;
  place?: PlaceScope;
  network?: ContextScope;
  focus_mode?: ContextScope;
}

// ---------------------------------------------------------------------------
// Templates (killjoy_api::template)

export interface Terms {
  time?: RuleTime;
  retire?: RetireTerms;
  name?: string;
  only?: WhenScope;
}

export interface DailyLimit extends Terms {
  target: Target;
  limit_seconds: number;
  action?: Action[];
}

export interface Bedtime extends Terms {
  days?: number[];
  start: number;
  end: number;
  allow?: Matcher[];
}

export interface FocusSession extends Terms {
  target: Target;
  from?: TimeMs;
  duration_ms: number;
}

export interface BreakTheLoop extends Terms {
  target: Target;
  opens: number;
  within_ms: number;
  action?: Action[];
}

export interface EarnIt extends Terms {
  target: Target;
  limit_seconds: number;
  earned: Source;
  at_least: number;
  grants_ms: number;
}

export interface LockNow extends Terms {
  duration_ms: number;
  allow?: Matcher[];
}

export interface AskSomeone extends Terms {
  target: Target;
  approver: Approver;
  condition?: string;
  opens_minutes: number;
  cap?: WayCap;
  action?: Action[];
}

export interface BlockWhen extends Terms {
  target: Target;
  action?: Action[];
}

export type Template =
  | { template: 'daily_limit'; params: DailyLimit }
  | { template: 'bedtime'; params: Bedtime }
  | { template: 'focus_session'; params: FocusSession }
  | { template: 'break_the_loop'; params: BreakTheLoop }
  | { template: 'earn_it'; params: EarnIt }
  | { template: 'lock_now'; params: LockNow }
  | { template: 'ask_someone'; params: AskSomeone }
  | { template: 'block_when'; params: BlockWhen };

export type TemplateName = Template['template'];

// ---------------------------------------------------------------------------
// Errors

export type ErrorCode =
  | 'bad_request'
  | 'forbidden'
  | 'not_found'
  | 'conflict'
  | 'unavailable'
  | 'internal';

export interface ErrorBody {
  error: { code: ErrorCode; message: string };
}
