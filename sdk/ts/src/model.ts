// Core event and rule types: the `data` of a body whose type starts with
// `core/`. They mirror `crates/killjoy-model/src/event.rs` and `rule.rs`, which
// are the source of truth. test/unit/model.test.ts checks every schema here
// against samples the Rust model serializes (testdata/vectors/model.json), in
// both directions, so a field or variant added on either side fails a test
// until the other side has it.
//
// Each name is both a schema (a value, used to check JSON from outside) and
// the type of what that schema accepts.

import { KilljoyError } from "./errors.ts";
import { CLIENT_ID, ENFORCED_RULE_ID, EVENT_ID, PERSON_ID, RULE_ID, STREAM_ID } from "./ids.ts";
import {
  type Infer,
  type InferInput,
  type Schema,
  U8_MAX,
  U16_MAX,
  U32_MAX,
  array,
  boolean,
  enumOf,
  integer,
  json,
  lazy,
  number,
  object,
  optional,
  pattern,
  record,
  string,
  tagged,
  variants,
  withDefault,
} from "./schema.ts";

/** Version of the rule model this SDK writes and understands. */
export const MODEL_VERSION = 4;

const clientId = () => pattern(CLIENT_ID, "a client id");
const personId = () => pattern(PERSON_ID, "a person id");
const streamId = () => pattern(STREAM_ID, "a stream id");
const ruleId = () => pattern(RULE_ID, "a rule id");
const eventId = () => pattern(EVENT_ID, "an event id");
/** Milliseconds since the Unix epoch. */
const timeMs = () => integer(Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER);
const u8 = () => integer(0, U8_MAX);
const u16 = () => integer(0, U16_MAX);
const u32 = () => integer(0, U32_MAX);
/** A Rust `u64`, limited to what a JavaScript number holds exactly. */
const u64 = () => integer(0, Number.MAX_SAFE_INTEGER);

// --- Rules -----------------------------------------------------------------

/** One level of an activity's identity. */
export const Matcher = variants("Matcher", [], {
  category: string(),
  service: string(),
  /** A platform app id: an Android package name, a desktop app id. */
  app: string(),
  /** A registrable domain. Matches its subdomains. */
  domain: string(),
  /** A section inside a service, such as YouTube Shorts. */
  section: object("Matcher.section", { service: string(), section: string() }),
  /** Activity on one device. */
  device: clientId(),
  /** A selection made on one device that nothing else can read. */
  local: object("Matcher.local", { device: clientId(), token: string() }),
});
export type Matcher = Infer<typeof Matcher>;

/** What a rule applies to: anything matching a matcher, or everything except what matches. */
export const Target = variants("Target", [], {
  any: array(Matcher),
  all_except: array(Matcher),
});
export type Target = Infer<typeof Target>;

/** What an aggregate adds up. */
export const Source = variants("Source", ["target_seconds", "target_opens", "target_items"], {
  /** Other events: the count of matching events, or the sum of one numeric field of their data. */
  events: object("Source.events", {
    /** The event type, such as `app.workout/finished`. */
    type: string(),
    /** Only events signed by this client count. */
    from: optional(clientId()),
    /** Only events signed by a valid device of this person count. Requires `min_version >= 3`. */
    from_person: optional(personId()),
    /** Sum this field of `data`. Counts events when absent. */
    field: optional(string()),
    /** Only events whose `data` has these string values count. */
    matching: optional(record(string())),
  }),
});
export type Source = Infer<typeof Source>;

export const Window = variants("Window", ["day", "week", "hour", "session"], {
  /** The last N milliseconds. */
  rolling_ms: u64(),
});
export type Window = Infer<typeof Window>;

export const Scope = enumOf("Scope", ["shared", "local"]);
export type Scope = Infer<typeof Scope>;

export const Cmp = enumOf("Cmp", ["over", "at_least", "under"]);
export type Cmp = Infer<typeof Cmp>;

/** A sum or count of matching events over a window, compared with a threshold. */
export const Aggregate = object("Aggregate", {
  source: Source,
  /** Optional target to measure instead of the rule's own target. Requires `min_version >= 2`. */
  target: optional(Target),
  window: Window,
  scope: withDefault(Scope, () => "shared" as const),
  cmp: Cmp,
  value: number(),
});
export type Aggregate = Infer<typeof Aggregate>;

/** Times of day on some days, in the rule's time zone. */
export const Schedule = object("Schedule", {
  /** ISO weekdays, 1 for Monday to 7 for Sunday. Absent means every day. */
  days: optional(array(u8())),
  /** Minute of the day the window starts, inclusive. */
  start: u16(),
  /** Minute of the day the window ends, exclusive. Not after `start` means it crosses midnight. */
  end: u16(),
});
export type Schedule = Infer<typeof Schedule>;

/** Holds while the latest `core/context` value for `key` on the device equals `is`. */
export const ContextIs = object("ContextIs", {
  key: string(),
  is: string(),
  fail_closed: optional(boolean()),
  max_age_ms: optional(u64()),
});
export type ContextIs = Infer<typeof ContextIs>;

export const DeviceMatch = variants("DeviceMatch", [], {
  client: clientId(),
  platform: string(),
});
export type DeviceMatch = Infer<typeof DeviceMatch>;

export const PlaceCondition = object("PlaceCondition", {
  name: string(),
  scope: optional(Scope),
  max_age_ms: optional(u64()),
});
export type PlaceCondition = Infer<typeof PlaceCondition>;

export type Condition =
  | "always"
  | { all: Condition[] }
  | { any: Condition[] }
  | { not: Condition }
  | { aggregate: Aggregate }
  | { schedule: Schedule }
  /** A one-off window. `from` is inclusive and `to` exclusive, on the relay's clock. */
  | { between: { from: number; to: number } }
  | { context: ContextIs }
  | { device: DeviceMatch }
  | { place: PlaceCondition };

/** `Condition` as a caller may write it, with defaulted fields left out. */
export type ConditionInput =
  | "always"
  | { all: ConditionInput[] }
  | { any: ConditionInput[] }
  | { not: ConditionInput }
  | { aggregate: InferInput<typeof Aggregate> }
  | { schedule: InferInput<typeof Schedule> }
  | { between: { from: number; to: number } }
  | { context: InferInput<typeof ContextIs> }
  | { device: DeviceMatch }
  | { place: InferInput<typeof PlaceCondition> };

export const Condition: Schema<Condition, ConditionInput> = lazy(() =>
  variants("Condition", ["always"], {
    all: array(Condition),
    any: array(Condition),
    not: Condition,
    aggregate: Aggregate,
    schedule: Schedule,
    between: object("Condition.between", { from: timeMs(), to: timeMs() }),
    context: ContextIs,
    device: DeviceMatch,
    place: PlaceCondition,
  }),
);

/** A rule's exit: while `when` holds, that rule (and only that rule) is lifted. */
export const Exit = object("Exit", {
  when: Condition,
  /** How long the rule stays lifted once the condition first holds. Absent: for as long as it holds. */
  grants_ms: optional(u64()),
  /** Optional short label a block screen can show for a custom exit. Display only. */
  label: optional(string()),
  /** Optional `https://` URL a block screen can offer to initiate a custom exit. Display only. */
  url: optional(string()),
});
export type Exit = Infer<typeof Exit>;

/** What a block does. A device uses the first action in a rule's list that it can enforce. */
export const Action = tagged("Action", "do", {
  inform: {},
  wait: { seconds: u32() },
  intent: {},
  /** `kind` names the task: `math`, `typing`. */
  task: { kind: string() },
  grayscale: {},
  slow_network: { kbps: u32() },
  hide_section: {},
  hold_notifications: {},
  block: { close: withDefault(boolean(), () => false) },
  lock_out: { allow: optional(array(Matcher)), screen_off: withDefault(boolean(), () => false) },
});
export type Action = Infer<typeof Action>;

export const RuleTime = object("RuleTime", {
  /** `"device"`, or an IANA zone name such as `"Europe/Lisbon"`. */
  zone: withDefault(string(), () => "device"),
  /** Minute of the day at which the rule's day starts. Defaults to 04:00. */
  day_resets: withDefault(u16(), () => 4 * 60),
});
export type RuleTime = Infer<typeof RuleTime>;

export const SilencePolicy = enumOf("SilencePolicy", ["ignore", "count_as_usage", "enforce"]);
export type SilencePolicy = Infer<typeof SilencePolicy>;

/** What a silent device costs. */
export const Silence = object("Silence", {
  policy: withDefault(SilencePolicy, () => "ignore" as const),
  /** How long without a heartbeat before a device counts as silent. */
  after_ms: withDefault(u64(), () => 15 * 60 * 1000),
});
export type Silence = Infer<typeof Silence>;

/** A signed `app.*` event that retires a block immediately as an alternative to waiting out its primary retirement terms. */
export const RetireEvent = object("RetireEvent", {
  /** An `app.<name>/<event>` type, such as `app.pay/buyout`. */
  type: string(),
  /** Only events signed by this client count. */
  from: clientId(),
  /** Only events whose `data` has these string values count. */
  matching: optional(record(string())),
});
export type RetireEvent = Infer<typeof RetireEvent>;

/** The terms on which a block can be retired. All primary fields that are set must be met; `or_event` is an alternative. */
export const RetireTerms = object("RetireTerms", {
  /** How long after a retirement request the rule stops applying. */
  delay_ms: withDefault(u64(), () => 0),
  /** The rule can't stop applying before this time. */
  not_before: optional(timeMs()),
  /** An approval by a client of this person is also required. */
  approver: optional(personId()),
  /** An alternative signed event that retires the block immediately when received by the relay. */
  or_event: optional(RetireEvent),
});
export type RetireTerms = Infer<typeof RetireTerms>;

export const RuleKind = enumOf("RuleKind", ["block", "allow"]);
export type RuleKind = Infer<typeof RuleKind>;

export const Rule = object("Rule", {
  id: ruleId(),
  kind: RuleKind,
  /** Who may retire the rule. */
  owner: personId(),
  /** Whose usage it covers. */
  subject: personId(),
  name: optional(string()),
  target: Target,
  /** When the rule is in force. */
  when: withDefault(Condition, (): Condition => "always"),
  unless: optional(Exit),
  /** For blocks: what to do, in order of preference. Absent for allows. */
  action: optional(array(Action)),
  time: withDefault(RuleTime, () => RuleTime.parse({})),
  on_silence: withDefault(Silence, () => Silence.parse({})),
  /** The lowest model version that can evaluate this rule. */
  min_version: withDefault(u32(), () => 1),
  retire: withDefault(RetireTerms, () => RetireTerms.parse({})),
});
export type Rule = Infer<typeof Rule>;
/** A rule as a caller may write it: every field with a default may be left out. */
export type RuleInput = InferInput<typeof Rule>;

function invalidRule(detail: string): KilljoyError {
  return new KilljoyError("invalid_argument", `invalid rule: ${detail}`);
}

function conditionRequiredVersion(condition: Condition): number {
  if (condition === "always") return 1;
  if ("all" in condition) return condition.all.reduce((max, c) => Math.max(max, conditionRequiredVersion(c)), 1);
  if ("any" in condition) return condition.any.reduce((max, c) => Math.max(max, conditionRequiredVersion(c)), 1);
  if ("not" in condition) return conditionRequiredVersion(condition.not);
  if ("aggregate" in condition) {
    const { source, target } = condition.aggregate;
    if (typeof source === "object" && (source.events.from_person !== undefined || source.events.type === UNLOCK_ANSWER)) {
      return 3;
    }
    if (target !== undefined) return 2;
  }
  if ("device" in condition || "place" in condition) return 4;
  if ("context" in condition && (condition.context.fail_closed || condition.context.max_age_ms !== undefined)) {
    return 4;
  }
  return 1;
}

/** The lowest model version needed to evaluate `rule`. */
export function requiredRuleVersion(rule: Pick<Rule, "when" | "unless">): number {
  return Math.max(
    conditionRequiredVersion(rule.when),
    rule.unless !== undefined ? conditionRequiredVersion(rule.unless.when) : 1,
  );
}

function validateCondition(condition: Condition): void {
  if (condition === "always") return;
  if ("all" in condition) condition.all.forEach(validateCondition);
  else if ("any" in condition) condition.any.forEach(validateCondition);
  else if ("not" in condition) validateCondition(condition.not);
  else if ("aggregate" in condition) {
    if (condition.aggregate.target !== undefined && typeof condition.aggregate.source === "object") {
      throw invalidRule("an events aggregate cannot set target");
    }
    if (
      typeof condition.aggregate.source === "object" &&
      condition.aggregate.source.events.from !== undefined &&
      condition.aggregate.source.events.from_person !== undefined
    ) {
      throw invalidRule("an events source cannot set both from and from_person");
    }
  } else if ("schedule" in condition) {
    const { start, end, days } = condition.schedule;
    if (start >= 24 * 60 || end >= 24 * 60) throw invalidRule("schedule times must be minutes of the day");
    if (days?.some((day) => day < 1 || day > 7)) throw invalidRule("schedule days must be 1 to 7");
  } else if ("between" in condition) {
    if (condition.between.to <= condition.between.from) {
      throw invalidRule("a between window must end after it starts");
    }
  }
}

/**
 * The constraints the types don't express, as `Rule::validate` in the Rust
 * model checks them. Devices ignore a rule that fails this.
 */
export function validateRule(rule: Rule): void {
  const actions = rule.action ?? [];
  if (rule.kind === "block" && actions.length === 0) throw invalidRule("a block needs at least one action");
  if (rule.kind === "allow" && actions.length > 0) throw invalidRule("an allow has no action");
  if (rule.kind === "allow" && rule.unless !== undefined) throw invalidRule("an allow has no exit");
  if (rule.time.day_resets >= 24 * 60) throw invalidRule("day_resets must be a minute of the day");
  validateCondition(rule.when);
  if (rule.unless) {
    validateCondition(rule.unless.when);
    if (rule.unless.url !== undefined) {
      const url = rule.unless.url;
      const valid =
        url.startsWith("https://") &&
        url.length > "https://".length &&
        !url.startsWith("https:///") &&
        !/[\s\u0000-\u001f\u007f]/.test(url);
      if (!valid) throw invalidRule("exit url must be an https:// URL with no whitespace");
    }
  }
  if (rule.retire.or_event !== undefined) {
    if (!APP_EVENT_TYPE.test(rule.retire.or_event.type)) {
      throw invalidRule(`retire.or_event.type "${rule.retire.or_event.type}" must be an app.<name>/<event> type`);
    }
  }
  const required = requiredRuleVersion(rule);
  if (rule.min_version < required) {
    throw invalidRule(`rule requires min_version ${required} or higher`);
  }
}

// --- Events ----------------------------------------------------------------

/**
 * Usage recorded as such: what devices recorded before they recorded
 * `core/foreground` and `core/presence` intervals, from which usage is now
 * derived. Still read as history. The body's `time` is when it started.
 */
export const Usage = object("Usage", {
  seconds: u32(),
  app: optional(string()),
  domain: optional(string()),
  service: optional(string()),
  category: optional(string()),
  section: optional(string()),
  /** Window title. Sensitive: `detail` streams only. */
  title: optional(string()),
  items: optional(u32()),
  typing: optional(boolean()),
  media: optional(boolean()),
});
export type Usage = Infer<typeof Usage>;

/**
 * What was in front on the sending device, from the body's `time` for
 * `duration_ms`: one interval of merged heartbeats. Whether the person was
 * there is recorded in `core/presence`; usage is derived from both.
 */
export const Foreground = object("Foreground", {
  duration_ms: u64(),
  app: optional(string()),
  domain: optional(string()),
  service: optional(string()),
  category: optional(string()),
  section: optional(string()),
  /** Window title. Sensitive: `detail` streams only. */
  title: optional(string()),
  /** It was playing sound. Absent means false. */
  audible: optional(boolean()),
  /**
   * A video the person could plainly see was playing, with or without
   * sound. Idle time counts while this or `audible` is set. Absent means
   * false.
   */
  video: optional(boolean()),
  items: optional(u32()),
});
export type Foreground = Infer<typeof Foreground>;

/** What was in front: an app, and the site and section it showed. */
export const Front = object("Front", {
  app: optional(string()),
  domain: optional(string()),
  service: optional(string()),
  category: optional(string()),
  section: optional(string()),
});
export type Front = Infer<typeof Front>;

/**
 * What was in a floating mini viewer (picture-in-picture) on the sending
 * device, from the body's `time` for `duration_ms`, beside what was in
 * front. Its time counts as use toward a target that matches the viewer and
 * doesn't match `over`, which already counts that time.
 */
export const Floating = object("Floating", {
  duration_ms: u64(),
  app: optional(string()),
  domain: optional(string()),
  service: optional(string()),
  category: optional(string()),
  section: optional(string()),
  /** What was in front throughout. Absent when nothing was. */
  over: optional(Front),
});
export type Floating = Infer<typeof Floating>;

export const PresenceState = enumOf("PresenceState", ["active", "idle", "locked"]);

/** Whether the person was there, from the body's `time` for `duration_ms`. */
export const Presence = object("Presence", {
  duration_ms: u64(),
  state: PresenceState,
});
export type Presence = Infer<typeof Presence>;

export const SessionKind = enumOf("SessionKind", ["unlock", "open"]);
export const SessionCause = enumOf("SessionCause", ["notification", "link", "launcher", "unknown"]);

/**
 * An unlock, or something coming to the front. An open's `from` is what was
 * in front just before it; a limit on opens counts the moments the front
 * moves into its target (`docs/engine.md`, "Aggregates").
 */
export const Session = object("Session", {
  kind: SessionKind,
  app: optional(string()),
  domain: optional(string()),
  service: optional(string()),
  category: optional(string()),
  section: optional(string()),
  from: optional(Front),
  cause: withDefault(SessionCause, () => "unknown" as const),
});
export type Session = Infer<typeof Session>;

export const Notification = object("Notification", { app: string(), service: optional(string()) });
export type Notification = Infer<typeof Notification>;

/** The context key now has this value on the sending device. */
export const Context = object("Context", { key: string(), value: string() });
export type Context = Infer<typeof Context>;

export const ReceiptKind = enumOf("ReceiptKind", ["enforced", "attempt", "exit_used", "unenforced", "tamper"]);

/** Something enforcement did or saw. */
export const Receipt = object("Receipt", {
  kind: ReceiptKind,
  rule: optional(pattern(ENFORCED_RULE_ID, "a rule id")),
  action: optional(string()),
  app: optional(string()),
  detail: optional(string()),
});
export type Receipt = Infer<typeof Receipt>;

/** Something the person said. */
export const Report = object("Report", {
  /** `intent`, `rating`. */
  kind: string(),
  text: optional(string()),
  value: optional(number()),
  app: optional(string()),
});
export type Report = Infer<typeof Report>;

/** One device's total for one of the subject's days. Replaced through its slot. */
export const Total = object("Total", {
  /** `YYYY-MM-DD` in the device's zone, with the day starting at 04:00. */
  day: string(),
  category: optional(string()),
  service: optional(string()),
  seconds: u32(),
});
export type Total = Infer<typeof Total>;

/** Asks for a rule to be retired, on the rule's own terms. */
export const Retire = object("Retire", { rule: ruleId() });
export type Retire = Infer<typeof Retire>;

/**
 * Cancels a pending retirement or release, named by the id of its
 * `core/retire` or `core/release` event.
 */
export const Cancel = object("Cancel", { retire: eventId() });
export type Cancel = Infer<typeof Cancel>;

export const Label = variants("Label", [], { category: string(), service: string() });
export type Label = Infer<typeof Label>;

/** Puts a member under a label, or takes it out. */
export const Mapping = object("Mapping", {
  op: enumOf("MappingOp", ["add", "remove"]),
  member: Matcher,
  label: Label,
});
export type Mapping = Infer<typeof Mapping>;

export const PlaceZone = tagged("PlaceZone", "kind", {
  circle: { lat: number(), lon: number(), radius_m: number() },
  wifi: { ssid: string() },
});
export type PlaceZone = Infer<typeof PlaceZone>;

export const Place = object("Place", {
  op: enumOf("MappingOp", ["add", "remove"]),
  name: string(),
  zone: PlaceZone,
});
export type Place = Infer<typeof Place>;

export const Location = object("Location", {
  lat: optional(number()),
  lon: optional(number()),
  accuracy_m: optional(number()),
});
export type Location = Infer<typeof Location>;

/** One device's contribution to one shared aggregate for the current window. */
export const Contribution = object("Contribution", {
  rule: ruleId(),
  aggregate: withDefault(u32(), () => 0),
  window_start: timeMs(),
  value: number(),
});
export type Contribution = Infer<typeof Contribution>;

/** "This device's service is running." Replaced through its slot. */
/**
 * How many rule, retire, cancel, mapping, attestation and release events a device has sent to the
 * `rules` stream, and a running hash of them. A device holding fewer of the
 * sender's events treats that sender's rules as unreadable until it catches up.
 */
export const RulesLog = object("RulesLog", { count: u64(), hash: string() });
export type RulesLog = Infer<typeof RulesLog>;

/**
 * Gives up the `rules` events of a revoked device that devices are missing:
 * a week after the relay receives it, a device that holds the prefix of the
 * device's rules log named in `rules` takes that prefix as all the device
 * sent, which lifts the block on everything it stood for. Events of the
 * device that arrive later still count.
 */
export const Release = object("Release", { client: clientId(), rules: RulesLog });
export type Release = Infer<typeof Release>;

/** How long after the relay receives a `core/release` it takes effect. */
export const RELEASE_DELAY_MS = 7 * 24 * 60 * 60 * 1000;

/** A stream epoch a device asks other devices to wrap the key of to it. */
export const WantedKey = object("WantedKey", { stream: streamId(), epoch: u32() });
export type WantedKey = Infer<typeof WantedKey>;

export const Heartbeat = object("Heartbeat", {
  version: u32(),
  clock: timeMs(),
  platform: string(),
  rules: optional(RulesLog),
  /** Stream epochs the sender may read but holds no key for (protocol.md, "Asking for a key"). */
  wants_keys: optional(array(WantedKey)),
});
export type Heartbeat = Infer<typeof Heartbeat>;

/** What a device can observe and enforce. */
export const Capabilities = object("Capabilities", {
  platform: string(),
  observe: withDefault(array(string()), () => []),
  enforce: withDefault(array(string()), () => []),
});
export type Capabilities = Infer<typeof Capabilities>;

/** A signed statement that something happened. */
export const Attestation = object("Attestation", {
  /**
   * `task`, `approval`, `payment`, `accept` (a device accepting a rule about its person, with the rule event id as `subject`),
   * the uses of a way through (`pass`, `scan`, `earned`), or anything a rule names. Rules count attestations only from a
   * device of their subject, so one an app or agent sends opens nothing.
   */
  kind: string(),
  subject: optional(string()),
  value: optional(number()),
  detail: optional(string()),
  /**
   * The start of the rule-day it speaks for, on a claim of earned time. Engines count an attestation with a `day` only
   * while its `received` time falls within that day of the rule.
   */
  day: optional(timeMs()),
});
export type Attestation = Infer<typeof Attestation>;

/** Maximum length (in Unicode scalar values) of an unlock condition or note. */
export const MAX_UNLOCK_NOTE_CHARS = 500;
export const UNLOCK_REQUEST = "core/unlock_request";
export const UNLOCK_ANSWER = "core/unlock_answer";

export const UnlockDecision = enumOf("UnlockDecision", ["grant", "decline"]);
export type UnlockDecision = Infer<typeof UnlockDecision>;

/** A request from a device of `rule.subject` asking the rule's approver to lift it temporarily. */
export const UnlockRequest = object("UnlockRequest", {
  rule: ruleId(),
  note: optional(string()),
  expires_at: timeMs(),
});
export type UnlockRequest = Infer<typeof UnlockRequest>;

/** An approver's answer to a `core/unlock_request` (or an unsolicited grant when `request` is absent). */
export const UnlockAnswer = object("UnlockAnswer", {
  rule: ruleId(),
  request: optional(eventId()),
  decision: UnlockDecision,
  note: optional(string()),
});
export type UnlockAnswer = Infer<typeof UnlockAnswer>;

/**
 * A change an agent suggests: a rule to add, one to retire, something to put
 * under a label or take out of one, or several of these. It does nothing
 * until a device acts on it; an accepted mapping is that device's own.
 */
export const Proposal = object("Proposal", {
  add: optional(Rule),
  retire: optional(ruleId()),
  mapping: optional(Mapping),
  place: optional(Place),
  reason: optional(string()),
});
export type Proposal = Infer<typeof Proposal>;

/** The engine's state up to `upto`. The engine defines the shape of `state`. */
export const Snapshot = object("Snapshot", { upto: u64(), state: json() });
export type Snapshot = Infer<typeof Snapshot>;

export const StreamClassSchema = enumOf("StreamClass", ["summary", "rules", "state", "detail", "ext"]);

export const DirectoryEntry = object("DirectoryEntry", {
  stream: streamId(),
  class: StreamClassSchema,
  owner: optional(clientId()),
  name: optional(string()),
});
export type DirectoryEntry = Infer<typeof DirectoryEntry>;

/** The streams whose ids can't be derived, plus any keepers. Replaced through its slot. */
export const Directory = object("Directory", {
  streams: array(DirectoryEntry),
  keepers: optional(array(clientId())),
});
export type Directory = Infer<typeof Directory>;

/** The schema of every core event type this SDK knows, by type name. */
export const CORE_EVENTS = {
  "core/usage": Usage,
  "core/foreground": Foreground,
  "core/floating": Floating,
  "core/presence": Presence,
  "core/session": Session,
  "core/notification": Notification,
  "core/context": Context,
  "core/receipt": Receipt,
  "core/report": Report,
  "core/total": Total,
  "core/rule": Rule,
  "core/retire": Retire,
  "core/cancel": Cancel,
  "core/release": Release,
  "core/mapping": Mapping,
  "core/place": Place,
  "core/location": Location,
  "core/contribution": Contribution,
  "core/heartbeat": Heartbeat,
  "core/capabilities": Capabilities,
  "core/attestation": Attestation,
  "core/unlock_request": UnlockRequest,
  "core/unlock_answer": UnlockAnswer,
  "core/proposal": Proposal,
  "core/snapshot": Snapshot,
  "core/directory": Directory,
} as const;

export type CoreEventType = keyof typeof CORE_EVENTS;
/** The `data` of each core event type. */
export type CoreEventData = { [K in CoreEventType]: Infer<(typeof CORE_EVENTS)[K]> };

export function isCoreEventType(type: string): type is CoreEventType {
  return Object.hasOwn(CORE_EVENTS, type);
}

/** The core types a device publishes through a slot, where a newer event replaces the older one. */
export const REPLACED_CORE_TYPES: readonly CoreEventType[] = [
  "core/total",
  "core/contribution",
  "core/heartbeat",
  "core/capabilities",
  "core/snapshot",
  "core/directory",
  "core/location",
];

/**
 * Whether an event of this type may carry a slot. Rules, retirements,
 * cancellations, mappings, receipts and every other appended core type may
 * not: if they could, their sender could take one back by sending a second
 * event in the same slot, which would lift a block with no delay. Types
 * outside `core/` may use slots freely. A `core/` type this version doesn't
 * know is treated as appended.
 */
export function mayHaveSlot(type: string): boolean {
  return !type.startsWith("core/") || (REPLACED_CORE_TYPES as readonly string[]).includes(type);
}

/** The readable content of an event: `{ "type", "time", "data" }`. */
export const Body = object("Body", {
  /** Namespaced type: `core/…` or `app.<name>/…`. */
  type: string(),
  /** When the thing happened, by the sender's clock. */
  time: timeMs(),
  data: withDefault(json(), () => null),
});
export type Body = Infer<typeof Body>;

/** `app.<name>/<event>`: lower-case letters, digits, `-`, `_` and `.` in both parts. */
export const APP_EVENT_TYPE = /^app\.[a-z0-9._-]+\/[a-z0-9._-]+$/;
