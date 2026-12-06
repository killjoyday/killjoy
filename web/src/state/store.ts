// Shared state: the connection, the device's status, rules and devices, and
// the live stream. Everything else is loaded by the screen that shows it.

import { computed, signal } from '@preact/signals';
import { Api, ApiError, takeToken } from '../api/client';
import type { Decision, Activity, DeviceInfo, ProposalItem, RuleState, Status, WatchMessage, TimeMs } from '../api/types';
import { watch } from '../api/watch';
import type { Context } from '../lib/describe';
import { browserZone } from '../lib/time';

export type Connection = 'starting' | 'ok' | 'offline' | 'unauthorized' | 'no-token';

export const api = new Api(typeof window === 'undefined' ? null : takeToken());

export const connection = signal<Connection>(api.hasToken() ? 'starting' : 'no-token');
export const status = signal<Status | null>(null);
export const rules = signal<RuleState[] | null>(null);
export const rulesError = signal<string | null>(null);
export const devices = signal<DeviceInfo[] | null>(null);
export const devicesError = signal<string | null>(null);
export const proposals = signal<ProposalItem[] | null>(null);
export const proposalsError = signal<string | null>(null);
/** The latest decision about what is in front, from /watch. */
export const current = signal<{ activity: Activity; decision: Decision; at: TimeMs } | null>(null);
/** Goes up on every (re)connection, so screens fetch afresh. */
export const epoch = signal(0);
/** The time, moved on every 20 seconds so relative times stay true. */
export const now = signal(Date.now());

export const zone = computed(() => status.value?.zone ?? browserZone());

/** Names for ids, for the plain-language readings. */
export const ctx = computed<Context>(() => ({
  zone: zone.value,
  now: now.value,
  person: status.value?.person,
  clients: Object.fromEntries((devices.value ?? []).map((d) => [d.id, d.this_device ? `${d.name} (this device)` : d.name])),
  rules: Object.fromEntries((rules.value ?? []).map((r) => [r.rule.id, r.rule.name || 'unnamed rule'])),
}));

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
    status.value = await api.status();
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

const devicesSoon = debounce(() => void refreshDevices(), 1500);
const statusSoon = debounce(() => void refreshStatus(), 1500);
const proposalsSoon = debounce(() => void refreshProposals(), 500);

let started = false;

/** Connects to the service and keeps the shared state fresh. */
export function start(): void {
  if (started || !api.hasToken()) return;
  started = true;
  api.onReachability((state) => {
    if (state === 'unauthorized') connection.value = 'unauthorized';
    else if (state === 'offline') connection.value = 'offline';
    else if (connection.value !== 'unauthorized') connection.value = 'ok';
  });
  setInterval(() => (now.value = Date.now()), 20_000);
  watch(api, {
    onOpen: () => {
      epoch.value += 1;
      void refreshStatus();
      void refreshRules();
      void refreshDevices();
      void refreshProposals();
    },
    onDown: (reason) => {
      connection.value = reason;
    },
    onMessage: (message) => {
      if (message.kind === 'rules') void refreshRules();
      if (message.kind === 'decision') current.value = { activity: message.activity, decision: message.decision, at: Date.now() };
      if (message.kind === 'event') {
        const type = message.event.type;
        if (type === 'core/heartbeat' || type === 'core/capabilities') devicesSoon();
        if (type === 'core/rule' || type === 'core/retire' || type === 'core/cancel') void refreshRules();
        if (type === 'core/proposal' || type === 'core/attestation') proposalsSoon();
        statusSoon();
      }
      for (const l of listeners) l(message);
    },
  });
}
