// The local API's calls, answered from the account instead of a device.
//
// Screens call `api.rules()`, `api.usageSummary(…)` and the rest whether
// they run in the dashboard a device serves or in the web app. Here, reads
// are answered by the WebAssembly core from the events this browser holds
// (the same Rust code a device answers them with), and writes go through the
// SDK, which checks them against this browser's grant and signs, encrypts
// and sends them. Calls only a device can answer, such as pairing another
// device, are refused.

import { type KilljoyEvent, KilljoyError, NotAllowedError, type Published } from '@killjoy/client';
import { Api, ApiError, type DetailQuery } from '../api/client';
import type {
  ContextResponse,
  Decision,
  Devices,
  Events,
  Mapping,
  NewRule,
  Place,
  Places,
  Proposals,
  Recorded,
  Releases,
  RetireStarted,
  Rule,
  RuleAdded,
  RuleExplanation,
  Rules,
  Status,
  StreamClass,
  Template,
  TimeMs,
  UnlockRequests,
  UnlockRequestsQuery,
  UsageDetail,
  UsageSummary,
  GroupBy,
} from '../api/types';
import { lastHeard, online, type Session } from './session';
import { version } from 'virtual:killjoy-build';

/** Runs a core call, turning its failures into the API's. */
function core<T>(call: () => string): T {
  try {
    return JSON.parse(call()) as T;
  } catch (error) {
    const text = error instanceof Error ? error.message : String(error);
    if (text.startsWith('bad_request: ')) throw new ApiError('bad_request', text.slice('bad_request: '.length), 400);
    if (text.startsWith('not_found: ')) throw new ApiError('not_found', text.slice('not_found: '.length), 404);
    throw new ApiError('internal', text, 500);
  }
}

/** Turns the SDK's failures into the API's. */
function refused(error: unknown): ApiError {
  if (error instanceof ApiError) return error;
  if (error instanceof NotAllowedError) return new ApiError('forbidden', error.message, 403);
  if (error instanceof KilljoyError) {
    if (error.code === 'transport') return new ApiError('offline', 'Can’t reach Killjoy right now.');
    if (error.code === 'invalid_argument') return new ApiError('bad_request', error.message, 400);
    if (error.code === 'revoked') return new ApiError('unauthorized', error.message, 401);
  }
  return new ApiError('internal', error instanceof Error ? error.message : String(error), 500);
}

function onlyDevices(): never {
  throw new ApiError('forbidden', 'This can only be done on one of your devices.', 403);
}

/** A boolean query parameter, as the local API reads it. */
const flag = (on: boolean | undefined) => (on ? true : undefined);

/** Leaves out what the local API would leave out of a query string. */
function query(q: object): string {
  return JSON.stringify(Object.fromEntries(Object.entries(q).filter(([, v]) => v !== undefined && v !== null && v !== '')));
}

export class AccountApi extends Api {
  constructor(private readonly session: Session) {
    super(null);
  }

  override hasToken(): boolean {
    return true;
  }

  override authHeader(): Record<string, string> {
    return {};
  }

  override request<T>(): Promise<T> {
    return Promise.reject(new ApiError('internal', 'the web app has no local service to call', 500));
  }

  #now(): TimeMs {
    return this.session.client.relayNow();
  }

  #at(): string {
    return JSON.stringify({ now: this.#now(), last_heard: lastHeard.value ?? undefined });
  }

  override status = async (): Promise<Status> => {
    const access = this.session.access();
    const records = this.session.client.accountRecords();
    return {
      version,
      model_version: 1,
      device: access.client,
      device_name: access.name,
      person: access.person,
      capabilities: { platform: 'web', observe: [], enforce: [] },
      zone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      now: this.#now(),
      clock_offset_ms: this.#now() - Date.now(),
      account: {
        account: records.account,
        relay: records.relay,
        connected: online.value,
        ...(lastHeard.value === null ? {} : { last_heard: lastHeard.value }),
      },
      outbox: 0,
      dropped: 0,
      rejected: 0,
      // The web app reads the relay's clock whenever it is online.
      clock: { ahead_ms: Date.now() - this.#now(), corrected: true },
    };
  };

  override devices = async (): Promise<Devices> => core(() => this.session.core.devices(this.#now()));
  override rules = async (): Promise<Rules> => {
    const answer = core<Rules>(() => this.session.core.rules(this.#at()));
    this.#wakeAt(answer);
    return answer;
  };

  #wake: ReturnType<typeof setTimeout> | null = null;

  /**
   * A device tells its dashboard when a rule's state changes with the clock,
   * such as a retirement coming due. Here nothing else would, so the next
   * such moment is worked out from the answer and the screens told then.
   */
  #wakeAt(answer: Rules): void {
    const now = this.#now();
    const times = answer.rules.flatMap((r) => [r.in_force_until, r.next_start, r.lifted_until, r.retired, ...(r.retiring ?? []).map((x) => x.at)]);
    const next = Math.min(...times.filter((t): t is number => t !== undefined && t > now));
    if (this.#wake) clearTimeout(this.#wake);
    this.#wake = null;
    // Beyond a day, the half-minute refresh will get there.
    if (Number.isFinite(next) && next - now < 86_400_000) {
      this.#wake = setTimeout(() => this.session.tick(), next - now + 250);
    }
  }
  /** What this browser is missing and the releases of it, to read. */
  override releases = async (): Promise<Releases> => core(() => this.session.core.releases(this.#at()));
  override explainRule = async (id: string): Promise<RuleExplanation> =>
    core(() => this.session.core.explain_rule(id, this.#at()));
  override usageSummary = async (from: TimeMs, to: TimeMs, group_by: GroupBy = 'category', active = false): Promise<UsageSummary> =>
    core(() => this.session.core.usage_summary(query({ from, to, group_by, active: flag(active) }), this.#now()));
  override usageDetail = async (q: DetailQuery & { limit?: number }): Promise<UsageDetail> =>
    core(() => this.session.core.usage_detail(query({ ...q, active: flag(q.active), flood: flag(q.flood) })));
  /** Those no device has answered, as far as this browser can read. */
  override proposals = async (): Promise<Proposals> => core(() => this.session.core.proposals(this.#now()));
  override unlockRequests = async (q: UnlockRequestsQuery = {}): Promise<UnlockRequests> =>
    core(() => this.session.core.unlock_requests(JSON.stringify(q), this.#now()));
  override places = async (): Promise<Places> => core(() => this.session.core.places(this.#now()));
  override context = async (): Promise<ContextResponse> => core(() => this.session.core.context(this.#now()));
  override events = async (q: {
    type?: string;
    stream_class?: StreamClass;
    sender?: string;
    from?: TimeMs;
    to?: TimeMs;
    limit?: number;
    order?: 'asc' | 'desc';
  }): Promise<Events> => core(() => this.session.core.events(query(q)));
  override decide = async (q: { app?: string; domain?: string }): Promise<Decision> =>
    core(() => this.session.core.decide(query(q), this.#at()));

  override addRule = async (rule: NewRule): Promise<RuleAdded> => this.#add(core<Rule>(() => this.session.core.new_rule(JSON.stringify(rule))));
  override addFromTemplate = async (template: Template): Promise<RuleAdded> =>
    this.#add(core<Rule>(() => this.session.core.template_rule(JSON.stringify(template), this.#now())));

  async #add(rule: Rule): Promise<RuleAdded> {
    const time = this.#now();
    try {
      const { kind, ...rest } = rule;
      const added = kind === 'block' ? await this.session.client.addBlock(rest, { time }) : await this.session.client.addAllow(rest, { time });
      this.#written(added.event, 'core/rule', added.rule, time);
      return { rule, event: added.event.id };
    } catch (error) {
      throw refused(error);
    }
  }

  override retireRule = async (id: string): Promise<RetireStarted> => {
    const time = this.#now();
    let published: Published;
    try {
      published = await this.session.client.retire(id, { time });
    } catch (error) {
      throw refused(error);
    }
    this.#written(published, 'core/retire', { rule: id }, time);
    // When it takes effect is the rule's business: ask the core, as a device would.
    const state = (await this.rules()).rules.find((r) => r.rule.id === id);
    const retirement = state?.retiring?.find((r) => r.event === published.id);
    return { event: published.id, ...(retirement?.at === undefined ? {} : { at: retirement.at }), needs_approval: retirement?.needs_approval ?? false };
  };

  override cancelRetirement = async (event: string): Promise<Recorded> => {
    const time = this.#now();
    try {
      const published = await this.session.client.cancelRetirement(event, { time });
      this.#written(published, 'core/cancel', { retire: event }, time);
      return { event: published.id };
    } catch (error) {
      throw refused(error);
    }
  };

  override changeMapping = async (mapping: Mapping): Promise<Recorded> => {
    const time = this.#now();
    try {
      const published = await this.session.client.changeMapping(mapping, { time });
      this.#written(published, 'core/mapping', mapping, time);
      return { event: published.id };
    } catch (error) {
      throw refused(error);
    }
  };

  override changePlace = async (place: Place): Promise<Recorded> => {
    const time = this.#now();
    try {
      const published = await this.session.client.changePlace(place, { time });
      this.#written(published, 'core/place', place, time);
      return { event: published.id };
    } catch (error) {
      throw refused(error);
    }
  };

  /**
   * Asks the person, on a device, to add a rule this browser may not add
   * itself. The rule is built as a device would build it.
   */
  proposeRule = async (rule: NewRule | Template, reason?: string): Promise<Recorded> => {
    const built =
      'template' in rule
        ? core<Rule>(() => this.session.core.template_rule(JSON.stringify(rule), this.#now()))
        : core<Rule>(() => this.session.core.new_rule(JSON.stringify(rule)));
    try {
      const published = await this.session.client.propose({ add: built, ...(reason ? { reason } : {}) });
      return { event: published.id };
    } catch (error) {
      throw refused(error);
    }
  };

  /** Asks the person, on a device, to retire a rule. */
  proposeRetire = async (id: string, reason?: string): Promise<Recorded> => {
    try {
      const published = await this.session.client.propose({ retire: id, ...(reason ? { reason } : {}) });
      return { event: published.id };
    } catch (error) {
      throw refused(error);
    }
  };

  /** Asks the person, on a device, to put something under a label or take it out. */
  proposeMapping = async (mapping: Mapping, reason?: string): Promise<Recorded> => {
    try {
      const published = await this.session.client.propose({ mapping, ...(reason ? { reason } : {}) });
      return { event: published.id };
    } catch (error) {
      throw refused(error);
    }
  };

  /** Takes in an event this browser just sent, so screens show it at once. */
  #written(published: Published, type: string, data: unknown, time: TimeMs): void {
    const access = this.session.access();
    const event: KilljoyEvent = {
      id: published.id,
      stream: published.stream,
      streamClass: 'rules',
      sender: access.client,
      senderKind: access.kind,
      senderPerson: access.person,
      seq: published.seq,
      received: published.received,
      type,
      time,
      data,
    };
    this.session.noteWritten(event);
  }

  // An acceptance counts only from a device of the person the rule is about.
  override acceptRule = onlyDevices;
  // So does a use of a way through: the web app shows them and can't use one.
  override useWay = onlyDevices;
  override requestUnlock = onlyDevices;
  override answerUnlockRequest = onlyDevices;
  override createAccount = onlyDevices;
  override accountSignInStatus = onlyDevices;
  override startAccountLink = onlyDevices;
  override completeAccountLink = onlyDevices;
  override accountLink = onlyDevices;
  override cancelAccountLink = onlyDevices;
  override detachAccount = onlyDevices;
  override startPairing = onlyDevices;
  override pairing = onlyDevices;
  override inspectPairing = onlyDevices;
  override acceptPairing = onlyDevices;
  // Only a device's answer to a proposal counts.
  override acceptProposal = onlyDevices;
  override declineProposal = onlyDevices;
  override revokeDevice = onlyDevices;
  // Giving up a device's missing rules, or keeping them, is for a device:
  // the web app only shows where it stands.
  override releaseDevice = onlyDevices;
  override cancelRelease = onlyDevices;
}
