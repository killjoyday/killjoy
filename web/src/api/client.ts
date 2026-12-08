// Calls to the local API over the loopback server, with the bearer token.
//
// The token arrives once as `?token=` on the page's URL (from `killjoy open`).
// It is kept in session storage, so it lasts for this tab only, and removed
// from the address bar so it doesn't linger in history or get copied along.

import type {
  AcceptPairing,
  AccountCreated,
  AccountDetached,
  AccountLinkCancelled,
  AccountLinkStarted,
  AccountLinkState,
  AccountSignInStatus,
  AdmitPerson,
  AnswerUnlock,
  ClockStatus,
  CompleteAccountLink,
  ContextResponse,
  CreateAccount,
  Decision,
  DeclineProposal,
  DeviceRevoked,
  JoinAsPerson,
  NewEvent,
  ReleaseStarted,
  Releases,
  Devices,
  ErrorBody,
  ErrorCode,
  Events,
  InspectPairing,
  Mapping,
  NewRule,
  PairingAccepted,
  PairingCancelled,
  PairingPreview,
  PairingStarted,
  PairingState,
  Place,
  Places,
  ProposalAccepted,
  Proposals,
  Recorded,
  RequestUnlock,
  RetireStarted,
  RuleAccepted,
  WayUse,
  WayUsed,
  RuleAdded,
  RuleExplanation,
  Rules,
  SetTimeRelay,
  StartAccountLink,
  StartPairing,
  Status,
  StreamClass,
  Template,
  TimeMs,
  UnlockAnswered,
  UnlockRequestCreated,
  UnlockRequests,
  UnlockRequestsQuery,
  UsageDetail,
  UsageSummary,
  GroupBy,
  ClientId,
  StoredEvent,
  Interval,
} from './types';

const TOKEN_KEY = 'killjoy.token';

/** Takes the token from the URL, if there, and returns the one to use. */
export function takeToken(location: Location = window.location, history: History = window.history): string | null {
  const params = new URLSearchParams(location.search);
  const fromUrl = params.get('token');
  if (fromUrl) {
    try {
      sessionStorage.setItem(TOKEN_KEY, fromUrl);
    } catch {
      // Storage can be unavailable; the token still works for this page.
    }
    params.delete('token');
    const query = params.toString();
    history.replaceState(history.state, '', `${location.pathname}${query ? `?${query}` : ''}${location.hash}`);
    return fromUrl;
  }
  try {
    return sessionStorage.getItem(TOKEN_KEY);
  } catch {
    return null;
  }
}

export function forgetToken(): void {
  try {
    sessionStorage.removeItem(TOKEN_KEY);
  } catch {
    // Nothing stored.
  }
}

/** Why a call failed. `offline` means the service didn't answer at all. */
export type FailureKind = ErrorCode | 'unauthorized' | 'offline';

export class ApiError extends Error {
  constructor(
    readonly kind: FailureKind,
    message: string,
    readonly status = 0,
  ) {
    super(message);
  }
}

/** Filters for `GET /usage/detail`; see `docs/local-api.md`. */
export interface DetailQuery {
  from: TimeMs;
  to: TimeMs;
  device?: string;
  app?: string;
  service?: string;
  category?: string;
  /** Only time the person was active. */
  active?: boolean;
  /** Join stretches of the same activity that touch. */
  flood?: boolean;
}

/** A boolean query parameter: sent when true, left out when false. */
const flag = (on: boolean | undefined) => (on ? 'true' : undefined);

type Listener = (state: 'ok' | 'offline' | 'unauthorized') => void;

export class Api {
  private listeners = new Set<Listener>();

  constructor(
    private token: string | null,
    private base = '',
  ) {}

  hasToken(): boolean {
    return !!this.token;
  }

  authHeader(): Record<string, string> {
    return this.token ? { Authorization: `Bearer ${this.token}` } : {};
  }

  /** Hears whether calls are reaching the service. */
  onReachability(listener: Listener): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  report(state: 'ok' | 'offline' | 'unauthorized'): void {
    for (const l of this.listeners) l(state);
  }

  async request<T>(method: 'GET' | 'POST', path: string, body?: unknown): Promise<T> {
    let response: Response;
    try {
      response = await fetch(`${this.base}/v1${path}`, {
        method,
        headers: {
          ...this.authHeader(),
          ...(body !== undefined ? { 'Content-Type': 'application/json' } : {}),
        },
        body: body !== undefined ? JSON.stringify(body) : method === 'POST' ? '{}' : undefined,
        cache: 'no-store',
        credentials: 'omit',
      });
    } catch {
      this.report('offline');
      throw new ApiError('offline', 'The Killjoy service isn’t answering.');
    }
    if (response.status === 401) {
      this.report('unauthorized');
      throw new ApiError('unauthorized', 'This page’s token was refused.', 401);
    }
    const text = await response.text();
    if (!response.ok) {
      // A proxy or a stopped service can answer without the API's body.
      if (response.status === 502 || response.status === 504) {
        this.report('offline');
        throw new ApiError('offline', 'The Killjoy service isn’t answering.', response.status);
      }
      this.report('ok');
      let parsed: ErrorBody | null = null;
      try {
        parsed = JSON.parse(text) as ErrorBody;
      } catch {
        // Not JSON.
      }
      throw new ApiError(parsed?.error.code ?? 'internal', parsed?.error.message ?? `HTTP ${response.status}`, response.status);
    }
    this.report('ok');
    return (text ? JSON.parse(text) : {}) as T;
  }

  get<T>(path: string, query?: Record<string, string | number | undefined | null>): Promise<T> {
    const params = new URLSearchParams();
    for (const [k, v] of Object.entries(query ?? {})) if (v !== undefined && v !== null && v !== '') params.set(k, String(v));
    const q = params.toString();
    return this.request<T>('GET', q ? `${path}?${q}` : path);
  }

  post<T>(path: string, body?: unknown): Promise<T> {
    return this.request<T>('POST', path, body);
  }

  // Endpoints, as docs/local-api.md lists them.

  status = () => this.get<Status>('/status');
  createAccount = (body: CreateAccount) => this.post<AccountCreated>('/account', body);
  accountSignInStatus = () => this.get<AccountSignInStatus>('/account/status');
  startAccountLink = (body: StartAccountLink) => this.post<AccountLinkStarted>('/account/link/start', body);
  completeAccountLink = (body: CompleteAccountLink) => this.post<void>('/account/link/complete', body);
  accountLink = () => this.get<AccountLinkState>('/account/link');
  cancelAccountLink = () => this.post<AccountLinkCancelled>('/account/link/cancel', {});
  detachAccount = () => this.post<AccountDetached>('/account/detach', {});
  startPairing = (body: StartPairing) => this.post<PairingStarted>('/pairing/start', body);
  joinAsPerson = (body: JoinAsPerson) => this.post<PairingStarted>('/pairing/join', body);
  pairing = () => this.get<PairingState>('/pairing');
  cancelPairing = () => this.post<PairingCancelled>('/pairing/cancel', {});
  invitePerson = () => this.post<PairingStarted>('/persons/invite', {});
  admitPerson = (body: AdmitPerson) => this.post<PairingAccepted>('/persons/admit', body);
  setTimeRelay = (body: SetTimeRelay) => this.post<ClockStatus>('/clock/relay', body);
  inspectPairing = (body: InspectPairing) => this.post<PairingPreview>('/pairing/inspect', body);
  acceptPairing = (body: AcceptPairing) => this.post<PairingAccepted>('/pairing/accept', body);
  addEvent = (body: NewEvent) => this.post<Recorded>('/events', body);
  devices = () => this.get<Devices>('/devices');
  revokeDevice = (id: ClientId) => this.post<DeviceRevoked>(`/devices/${encodeURIComponent(id)}/revoke`);
  releases = () => this.get<Releases>('/releases');
  releaseDevice = (id: ClientId) => this.post<ReleaseStarted>(`/devices/${encodeURIComponent(id)}/release`);
  cancelRelease = (event: string) => this.post<Recorded>(`/releases/${encodeURIComponent(event)}/cancel`);
  /** With `active`, only time the person was active (see `docs/local-api.md`). */
  usageSummary = (from: TimeMs, to: TimeMs, group_by: GroupBy = 'category', active = false) =>
    this.get<UsageSummary>('/usage/summary', { from, to, group_by, active: flag(active) });
  usageDetail = (q: DetailQuery & { limit?: number }) =>
    this.get<UsageDetail>('/usage/detail', { ...q, active: flag(q.active), flood: flag(q.flood) });
  events = (q: { type?: string; stream_class?: StreamClass; sender?: string; from?: TimeMs; to?: TimeMs; limit?: number; order?: 'asc' | 'desc' }) =>
    this.get<Events>('/events', q);
  rules = () => this.get<Rules>('/rules');
  addRule = (rule: NewRule) => this.post<RuleAdded>('/rules', rule);
  addFromTemplate = (template: Template) => this.post<RuleAdded>('/rules/from-template', template);
  explainRule = (id: string) => this.get<RuleExplanation>(`/rules/${encodeURIComponent(id)}/explain`);
  retireRule = (id: string) => this.post<RetireStarted>(`/rules/${encodeURIComponent(id)}/retire`);
  /** Accepts a rule someone else made about this device's person. */
  acceptRule = (id: string) => this.post<RuleAccepted>(`/rules/${encodeURIComponent(id)}/accept`);
  /** Uses a block's way through; the device checks it first. */
  useWay = (id: string, use: WayUse) => this.post<WayUsed>(`/rules/${encodeURIComponent(id)}/way`, { use });
  /** Requests a temporary approval unlock on a block. */
  requestUnlock = (id: string, body: RequestUnlock = {}) =>
    this.post<UnlockRequestCreated>(`/rules/${encodeURIComponent(id)}/unlock-requests`, body);
  /** Lists unlock requests visible to this device. */
  unlockRequests = (q: UnlockRequestsQuery = {}) =>
    this.get<UnlockRequests>('/unlock-requests', {
      ...(q.status ? { status: q.status } : {}),
      ...(q.for_me ? { for_me: 'true' } : {}),
      ...(q.rule ? { rule: q.rule } : {}),
    });
  /** Grants or declines an open unlock request. */
  answerUnlockRequest = (event: string, body: AnswerUnlock) =>
    this.post<UnlockAnswered>(`/unlock-requests/${encodeURIComponent(event)}/answer`, body);
  cancelRetirement = (event: string) => this.post<Recorded>(`/retirements/${encodeURIComponent(event)}/cancel`);
  changeMapping = (mapping: Mapping) => this.post<Recorded>('/mappings', mapping);
  places = () => this.get<Places>('/places');
  changePlace = (place: Place) => this.post<Recorded>('/places', place);
  context = () => this.get<ContextResponse>('/context');
  decide = (q: { app?: string; domain?: string }) => this.get<Decision>('/decide', q);
  proposals = () => this.get<Proposals>('/proposals');
  acceptProposal = (event: string) => this.post<ProposalAccepted>(`/proposals/${encodeURIComponent(event)}/accept`);
  declineProposal = (event: string, body?: DeclineProposal) =>
    this.post<Recorded>(`/proposals/${encodeURIComponent(event)}/decline`, body ?? {});

  /**
   * Every usage interval in `[from, to)`, however many. The API returns at
   * most `limit` of the latest, so this walks back from `to`.
   */
  async allIntervals(q: DetailQuery): Promise<Interval[]> {
    const limit = 1000;
    const out: Interval[] = [];
    const seen = new Set<string>();
    let to = q.to;
    for (let page = 0; page < 50; page += 1) {
      const { intervals } = await this.usageDetail({ ...q, to, limit });
      // Pieces of one interval share its event, so a piece is its event and start.
      const key = (i: Interval) => `${i.event}@${i.start}`;
      const fresh = intervals.filter((i) => !seen.has(key(i)));
      for (const i of fresh) seen.add(key(i));
      out.unshift(...fresh);
      if (intervals.length < limit || fresh.length === 0) break;
      // Intervals starting at the same instant as the oldest are fetched again and skipped.
      to = intervals[0]!.start + 1;
    }
    return out;
  }

  /** Every event matching `q` with body time in `[from, to)`, oldest first. */
  async allEvents(q: { type?: string; stream_class?: StreamClass; sender?: string; from: TimeMs; to: TimeMs }): Promise<StoredEvent[]> {
    const limit = 1000;
    const out: StoredEvent[] = [];
    const seen = new Set<string>();
    let from = q.from;
    for (let page = 0; page < 50; page += 1) {
      const { events } = await this.events({ ...q, from, limit, order: 'asc' });
      const fresh = events.filter((e) => !seen.has(e.id));
      for (const e of fresh) seen.add(e.id);
      out.push(...fresh);
      if (events.length < limit || fresh.length === 0) break;
      from = events[events.length - 1]!.time;
    }
    return out;
  }
}
