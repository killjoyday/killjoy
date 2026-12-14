// Shared state: the connection, the device's status, rules and devices, and
// the live stream. Everything else is loaded by the screen that shows it.

import { computed, signal } from '@preact/signals';
import { Api, ApiError, takeToken } from '../api/client';
import type {
  Decision,
  Activity,
  DeviceInfo,
  ProposalItem,
  RuleState,
  Status,
  UnlockRequestView,
  WatchMessage,
  TimeMs,
} from '../api/types';
import { watch } from '../api/watch';
import type { Context } from '../lib/describe';
import { list } from '../lib/format';
import { browserZone } from '../lib/time';

export type Connection = 'starting' | 'ok' | 'offline' | 'unauthorized' | 'no-token';

// `let`, so the web app can answer the same calls from the account instead
// (see `useBackend` and src/account/).
export let api: Api = new Api(typeof window === 'undefined' ? null : takeToken());
let follow: typeof watch = watch;
/** True in the web app, which is a client of the account rather than a device's own page. */
export const webApp = signal(false);

export const connection = signal<Connection>(api.hasToken() ? 'starting' : 'no-token');
export const status = signal<Status | null>(null);
export const rules = signal<RuleState[] | null>(null);
export const rulesError = signal<string | null>(null);
export const devices = signal<DeviceInfo[] | null>(null);
export const devicesError = signal<string | null>(null);
export const proposals = signal<ProposalItem[] | null>(null);
export const proposalsError = signal<string | null>(null);
export const unlockRequests = signal<UnlockRequestView[] | null>(null);
/** The latest decision about what is in front, from /watch. */
export const current = signal<{ activity: Activity; decision: Decision; at: TimeMs } | null>(null);
/** Goes up on every (re)connection, so screens fetch afresh. */
export const epoch = signal(0);
/** The time, kept on the service's clock from GET /status and moved on every 20 seconds. */
export const now = signal(Date.now());
let clockOffset = 0;

/** Current time on the service's clock (from GET /status, advancing locally between refreshes). */
export function currentNow(): TimeMs {
  return Date.now() + clockOffset;
}

export const zone = computed(() => status.value?.zone ?? browserZone());

/** Names for ids, for the plain-language readings. */
export const ctx = computed<Context>(() => ({
  zone: zone.value,
  standalone: !webApp.value && !!status.value && !status.value.account,
  now: now.value,
  person: status.value?.person,
  clients: Object.fromEntries(
    (devices.value ?? []).map((d) => [d.id, d.this_device ? `${d.name} (${webApp.value ? 'this browser' : 'this device'})` : d.name]),
  ),
  rules: Object.fromEntries((rules.value ?? []).map((r) => [r.rule.id, r.rule.name || 'unnamed rule'])),
  people: peopleNames(devices.value ?? [], status.value?.person),
}));

/** Calls each other person by their devices: "the person on Sam’s phone". */
function peopleNames(list_: DeviceInfo[], me: string | undefined): Record<string, string> {
  const names = new Map<string, string[]>();
  for (const d of list_) {
    if (d.person === me || d.kind !== 'device') continue;
    names.set(d.person, [...(names.get(d.person) ?? []), d.name]);
  }
  return Object.fromEntries([...names].map(([id, n]) => [id, `the person on ${list(n)}`]));
}

export function clientName(id: string): string {
  return ctx.value.clients?.[id] ?? `${id.slice(0, 10)}…`;
}

type WatchListener = (message: WatchMessage) => void;
const listeners = new Set<WatchListener>();

/** Hears every /watch message. Returns the function that stops listening. */
export function onWatch(listener: WatchListener): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function debounce(fn: () => void, ms: number): () => void {
  let timer: ReturnType<typeof setTimeout> | null = null;
  return () => {
    if (timer) clearTimeout(timer);
    timer = setTimeout(fn, ms);
  };
}

export async function refreshStatus(): Promise<void> {
  try {
    const s = await api.status();
    clockOffset = s.now - Date.now();
    now.value = s.now;
    status.value = s;
  } catch {
    // Reachability is reported by the client.
  }
}

export async function refreshRules(): Promise<void> {
  try {
    rules.value = (await api.rules()).rules;
    rulesError.value = null;
  } catch (e) {
    if (e instanceof ApiError && e.kind !== 'offline') rulesError.value = e.message;
  }
}

export async function refreshDevices(): Promise<void> {
  try {
    devices.value = (await api.devices()).devices;
    devicesError.value = null;
  } catch (e) {
    if (e instanceof ApiError && e.kind !== 'offline') devicesError.value = e.message;
  }
}

export async function refreshProposals(): Promise<void> {
  try {
    proposals.value = (await api.proposals()).proposals;
    proposalsError.value = null;
  } catch (e) {
    if (e instanceof ApiError && e.kind !== 'offline') proposalsError.value = e.message;
  }
}

export async function refreshUnlockRequests(): Promise<void> {
  try {
    unlockRequests.value = (await api.unlockRequests({ status: 'open', for_me: true })).requests;
  } catch {
    // Ignore when an older daemon doesn't implement /unlock-requests yet.
  }
}

const devicesSoon = debounce(() => void refreshDevices(), 1500);
const statusSoon = debounce(() => void refreshStatus(), 1500);
const rulesSoon = debounce(() => void refreshRules(), 1000);
const proposalsSoon = debounce(() => void refreshProposals(), 500);
const unlocksSoon = debounce(() => void refreshUnlockRequests(), 500);

let started = false;
let stopWatch: (() => void) | null = null;
let stopReachability: (() => void) | null = null;
let clockTimer: ReturnType<typeof setInterval> | null = null;
let statusTimer: ReturnType<typeof setInterval> | null = null;

/**
 * Answers the screens' calls with `backend`, and hears changes from
 * `following` instead of the local service's /watch. Call before `start`.
 * Set `options.webApp` to `false` when `backend` talks to a real device
 * (such as the browser extension's own device node or desktop service).
 */
export function useBackend(
  backend: Api,
  following: typeof watch,
  options: { webApp?: boolean } = {},
): void {
  stopWatch?.();
  stopWatch = null;
  stopReachability?.();
  stopReachability = null;
  if (clockTimer) {
    clearInterval(clockTimer);
    clockTimer = null;
  }
  if (statusTimer) {
    clearInterval(statusTimer);
    statusTimer = null;
  }
  started = false;
  api = backend;
  follow = following;
  webApp.value = options.webApp ?? true;
  connection.value = 'starting';
}

/** Connects to the service and keeps the shared state fresh. */
export function start(): void {
  if (started || !api.hasToken()) return;
  started = true;
  stopReachability = api.onReachability((state) => {
    if (state === 'unauthorized') connection.value = 'unauthorized';
    else if (state === 'offline') connection.value = 'offline';
    else if (connection.value !== 'unauthorized') connection.value = 'ok';
  });
  clockTimer = setInterval(() => (now.value = currentNow()), 20_000);
  if (!webApp.value) {
    // Sync errors, revocation, and clock drift change on the node without
    // emitting a core event, so poll /status lightly to keep notices live.
    statusTimer = setInterval(() => {
      if (connection.value === 'ok') void refreshStatus();
    }, 5_000);
  }
  stopWatch = follow(api, {
    onOpen: () => {
      epoch.value += 1;
      void refreshStatus();
      void refreshRules();
      void refreshDevices();
      void refreshProposals();
      void refreshUnlockRequests();
    },
    onDown: (reason) => {
      connection.value = reason;
    },
    onMessage: (message) => {
      if (message.kind === 'rules') {
        void refreshRules();
        unlocksSoon();
        statusSoon();
      }
      if (message.kind === 'decision') current.value = { activity: message.activity, decision: message.decision, at: currentNow() };
      if (message.kind === 'event') {
        const type = message.event.type;
        if (type === 'core/heartbeat' || type === 'core/capabilities') devicesSoon();
        if (type === 'core/rule' || type === 'core/retire' || type === 'core/cancel') void refreshRules();
        if (type === 'core/foreground' || type === 'core/floating' || type === 'core/usage' || type === 'core/contribution') rulesSoon();
        if (type === 'core/proposal' || type === 'core/attestation') proposalsSoon();
        if (type === 'core/unlock_request' || type === 'core/unlock_answer') unlocksSoon();
        statusSoon();
      }
      for (const l of listeners) l(message);
    },
  });
}
