// The web app's membership of the account: its identity, pairing, and the
// account's events held in the WebAssembly core.
//
// The SDK (`@mast/client`) holds the identity, pairs, fetches events and
// checks each one's signature against its sender's grant before decrypting
// it. Verified events are fed to the WebAssembly core and cached in the same
// SealedIndexedDbStorage (under the same non-extractable WebCrypto key) so
// later visits fetch only what is new. The cache is dropped on revocation and
// on "forget this browser", and any corrupt or stale cache falls back to a
// full fetch. See docs/web-app.md for what is stored at rest.

import { signal } from '@preact/signals';
import {
  type Access,
  ACCOUNT_LINK_TTL_MS,
  AccountLink,
  AccountsClient,
  type EventSubscription,
  type MastEvent,
  MastClient,
  MastError,
  type PairingCode,
  RelayError,
  SealedIndexedDbStorage,
} from '@mast/client';
import { accountsUrl } from 'virtual:mast-build';
import type { StoredEvent, WatchMessage } from '../api/types';
import { type Rights, rights } from '../state/rights';
import { browserZone } from '../lib/time';
import { EventCache } from './cache';
import { Account, loadCore } from './core';

export type Phase =
  | { kind: 'loading' }
  /** No account: show the join screen. */
  | { kind: 'new' }
  /** Showing a code, waiting for a device to admit this browser. */
  | { kind: 'pairing'; code: PairingCode }
  /** Waiting for the person to confirm sign-in in the browser. */
  | { kind: 'signing_in'; url: string; checkCode: string; expiresAt: number }
  /** Admitted: reading the account. `ready` once the backlog is in. */
  | { kind: 'joined'; ready: boolean }
  /** A device took this browser's access away, or the grant ran out. */
  | { kind: 'revoked'; message: string }
  /** Something went wrong that the person needs to see. */
  | { kind: 'failed'; message: string };

export const phase = signal<Phase>({ kind: 'loading' });
/** Whether the relay is answering. */
export const online = signal(true);
/** When the relay last answered. */
export const lastHeard = signal<number | null>(null);

/**
 * A listing of the relay's that contradicted the order in which this browser
 * saw devices and apps let in on an earlier visit (crates/mast-web,
 * `Dispute`). The core kept what it saw first and didn't follow it.
 */
export interface GrantOrderDispute {
  kind: 'earlier_version2' | 'late_version1';
  client: string;
  listed_at: number;
  cut_off: number;
}

/** Every such listing seen on this visit. */
export const grantOrderDisputes = signal<GrantOrderDispute[]>([]);

/** What the web app calls itself when asking to join. */
export const CLIENT_NAME = 'Web app';

type Listener = (message: WatchMessage) => void;

/** Events taken in one go: big enough to load quickly, small enough to keep the page responsive. */
const BATCH = 500;

export class Session {
  readonly client: MastClient;
  #core: Account | null = null;
  #subscription: EventSubscription | null = null;
  #listeners = new Set<Listener>();
  #pending: MastEvent[] = [];
  #flushing = false;
  #grantsSeen = '';
  #cachedStreams = '';
  #liveSkippedAt: number | null = null;
  #timers: ReturnType<typeof setInterval>[] = [];
  #storage: SealedIndexedDbStorage;
  #cache: EventCache;

  private constructor(client: MastClient, storage: SealedIndexedDbStorage) {
    this.client = client;
    this.#storage = storage;
    this.#cache = new EventCache(storage);
  }

  static async open(): Promise<Session> {
    const storage = new SealedIndexedDbStorage('mast-web-app');
    const [client] = await Promise.all([MastClient.open({ storage }), loadCore()]);
    const session = new Session(client, storage);
    if (client.state === 'joined') {
      void session.#join();
    } else if (client.state === 'pairing') {
      const code = client.pendingPairing();
      if (code && code.expiresAt > Date.now()) {
        phase.value = { kind: 'pairing', code };
        void session.#await();
      } else {
        await client.cancelPairing();
        phase.value = { kind: 'new' };
      }
    } else {
      phase.value = { kind: 'new' };
    }
    return session;
  }

  /** Puts this browser's keys in a pairing mailbox and shows the code. */
  async startPairing(relay: string): Promise<void> {
    const code = await this.client.startPairing({ relay, name: CLIENT_NAME, kind: 'app' });
    phase.value = { kind: 'pairing', code };
    void this.#await();
  }

  async cancelPairing(): Promise<void> {
    this.#abort?.abort();
    await this.client.cancelPairing();
    phase.value = { kind: 'new' };
  }

  /**
   * Starts a sign-in link (`purpose: "join"`) against the accounts service,
   * returns the link URL to open, and polls in the background until the
   * bundle arrives, then joins this browser as an `app` client.
   */
  async startSignIn(baseUrl = accountsUrl): Promise<{ url: string; checkCode: string; expiresAt: number }> {
    this.#abort?.abort();
    const accounts = new AccountsClient({ baseUrl });
    const link = AccountLink.generate();
    try {
      await accounts.createLink({
        id: link.id,
        key: link.publicKeyB64,
        name: CLIENT_NAME,
        kind: 'app',
        purpose: 'join',
      });
    } catch (error) {
      link.zeroize();
      throw error;
    }
    const url = accounts.linkUrl(link.id);
    const expiresAt = Date.now() + ACCOUNT_LINK_TTL_MS;
    const started = { url, checkCode: link.checkCode, expiresAt };
    phase.value = { kind: 'signing_in', ...started };
    void this.#awaitSignIn(accounts, link, expiresAt);
    return started;
  }

  cancelSignIn(): void {
    this.#abort?.abort();
    this.#abort = null;
    phase.value = { kind: 'new' };
  }

  #abort: AbortController | null = null;

  async #awaitSignIn(accounts: AccountsClient, link: AccountLink, expiresAt: number): Promise<void> {
    const abort = new AbortController();
    this.#abort = abort;
    try {
      let box: string | undefined;
      while (box === undefined) {
        if (abort.signal.aborted) return;
        try {
          box = await accounts.getLinkAnswer(link.id);
        } catch (error) {
          const waiting = error instanceof RelayError ? error.relayCode === 'not_found' || error.retryable : true;
          if (!waiting) throw error;
          if (Date.now() >= expiresAt) {
            phase.value = { kind: 'failed', message: 'The sign-in link expired before it was confirmed.' };
            return;
          }
          const retryAfterMs = error instanceof RelayError ? (error.retryAfterMs ?? 0) : 0;
          const waitMs = Math.min(Math.max(1500, retryAfterMs), Math.max(0, expiresAt - Date.now()));
          await sleepAbortable(waitMs, abort.signal);
        }
      }
      if (abort.signal.aborted) return;
      const answer = link.openAnswer(box);
      if (answer.kind !== 'join') {
        phase.value = {
          kind: 'failed',
          message: 'This sign-in has no Mast account yet. Create an account on a device first, then sign in here.',
        };
        return;
      }
      await this.client.joinFromBundle(answer.bundle, { name: CLIENT_NAME });
      await this.#join();
    } catch (error) {
      if (abort.signal.aborted) return;
      phase.value = { kind: 'failed', message: message(error) };
    } finally {
      link.zeroize();
    }
  }

  async #await(): Promise<void> {
    this.#abort = new AbortController();
    try {
      await this.client.waitForAdmission({ signal: this.#abort.signal, pollMs: 1500 });
      await this.#join();
    } catch (error) {
      if (error instanceof MastError && error.code === 'aborted') return;
      if (error instanceof MastError && error.code === 'pairing_expired') {
        phase.value = { kind: 'new' };
        return;
      }
      phase.value = { kind: 'failed', message: message(error) };
    }
  }

  /** Removes the identity and everything held from this browser. Its grant stays valid until a device revokes it. */
  async forget(): Promise<void> {
    this.#stop();
    this.#core?.free();
    this.#core = null;
    rights.value = null;
    grantOrderDisputes.value = [];
    await this.#cache.clear();
    await this.client.forget();
    await this.#storage.destroy();
    phase.value = { kind: 'new' };
  }

  get core(): Account {
    if (!this.#core) throw new MastError('not_joined', 'this browser has not joined an account');
    return this.#core;
  }

  /** Hears what changed, in the shape the local API's /watch sends. */
  onMessage(listener: Listener): () => void {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  }

  access(): Access {
    return this.client.access();
  }

  async #join(): Promise<void> {
    phase.value = { kind: 'joined', ready: false };
    try {
      const access = await this.client.refresh();
      online.value = true;
      lastHeard.value = Date.now();
      const records = this.client.accountRecords();
      this.#core?.free();
      this.#core = new Account(
        JSON.stringify({
          account: records.account,
          me: this.client.clientId,
          person: records.person,
          roots: records.roots,
          secret: records.accountSecret,
          own_ext: records.ownStream ?? undefined,
          name: access.name,
          zone: browserZone(),
          // The cut-off for version 1 grants this browser saved with its
          // stored account, so the relay can't move it between visits.
          first_v2: records.firstV2 ?? undefined,
          keepers: records.keepers,
        }),
      );
      this.#noteGrants();
      const streams = this.#readableStreams();
      this.#cachedStreams = streams.join(',');
      this.#liveSkippedAt = null;
      const scope = { account: records.account, client: this.client.clientId, streams };
      const cached = await this.#cache.load(scope);
      let after = 0;
      if (cached) {
        for (let i = 0; i < cached.events.length; i += BATCH) {
          this.#ingest(cached.events.slice(i, i + BATCH), false);
        }
        after = cached.cursor;
      } else {
        await this.#cache.reset(scope);
      }

      // Fetch only events after the cached cursor (or from 0 on a cold/invalid cache).
      let skippedAt = Infinity;
      let maxSeq = after;
      let batch: MastEvent[] = [];
      for await (const event of this.client.events({
        after,
        onSkip: (skipped) => {
          if ((skipped.reason === 'no_key' || skipped.reason === 'not_authorized') && skipped.seq !== undefined) {
            skippedAt = Math.min(skippedAt, skipped.seq);
          }
        },
      })) {
        maxSeq = Math.max(maxSeq, event.seq);
        batch.push(event);
        if (batch.length >= BATCH) {
          this.#ingest(batch, false);
          await this.#persist(batch, maxSeq, skippedAt);
          batch = [];
        }
      }
      if (batch.length > 0) {
        this.#ingest(batch, false);
        await this.#persist(batch, maxSeq, skippedAt);
      }
      this.#follow(Math.max(this.core.cursor(), after));
      phase.value = { kind: 'joined', ready: true };
      this.#emit({ kind: 'rules' });
    } catch (error) {
      await this.#ended(error);
    }
  }

  #follow(after: number): void {
    this.#subscription = this.client.subscribe({
      after,
      refreshMs: 60_000,
      onSkip: (skipped) => {
        if ((skipped.reason === 'no_key' || skipped.reason === 'not_authorized') && skipped.seq !== undefined) {
          this.#liveSkippedAt = Math.min(this.#liveSkippedAt ?? Infinity, skipped.seq);
        }
      },
      onEvent: (event) => {
        online.value = true;
        lastHeard.value = Date.now();
        this.#pending.push(event);
        if (!this.#flushing) {
          this.#flushing = true;
          // Events delivered together are taken together.
          setTimeout(() => {
            this.#flushing = false;
            const batch = this.#pending;
            this.#pending = [];
            this.#ingest(batch, true);
            if (batch.length > 0) {
              const maxSeq = batch.reduce((m, e) => Math.max(m, e.seq), 0);
              void this.#persist(batch, maxSeq, this.#liveSkippedAt ?? Infinity);
            }
          }, 50);
        }
      },
      onDisconnect: () => {
        online.value = false;
      },
      onEnd: (error) => {
        if (error) void this.#ended(error);
      },
    });
    // Grants change when a device admits or removes a client, and what is in
    // force changes with the clock: check both now and then.
    this.#timers.push(
      setInterval(() => {
        this.client.refresh().then(
          () => {
            online.value = true;
            lastHeard.value = Date.now();
            if (this.#noteGrants()) this.#emit({ kind: 'rules' });
          },
          (error: unknown) => {
            if (error instanceof MastError && error.code === 'revoked') void this.#ended(error);
            else online.value = false;
          },
        );
      }, 30_000),
      setInterval(() => this.#emit({ kind: 'rules' }), 30_000),
    );
  }

  #readableStreams(): string[] {
    return this.client
      .access()
      .streams.filter((s) => s.read)
      .map((s) => s.stream)
      .sort();
  }

  async #persist(events: readonly MastEvent[], maxSeq: number, skippedAt: number): Promise<void> {
    if (skippedAt < Infinity) {
      const safe = events.filter((e) => e.seq < skippedAt);
      const safeCursor = Math.min(maxSeq, Math.max(0, skippedAt - 1));
      if (safe.length > 0 || safeCursor > 0) {
        await this.#cache.append(safe, safeCursor);
      }
      return;
    }
    await this.#cache.append(events, maxSeq);
  }

  #stop(): void {
    this.#abort?.abort();
    this.#subscription?.close();
    this.#subscription = null;
    for (const timer of this.#timers) clearInterval(timer);
    this.#timers = [];
  }

  async #ended(error: unknown): Promise<void> {
    this.#stop();
    if (error instanceof MastError && error.code === 'revoked') {
      this.#core?.free();
      this.#core = null;
      rights.value = null;
      this.#cachedStreams = '';
      await this.#cache.clear();
      phase.value = {
        kind: 'revoked',
        message: 'A device removed this browser from the account, or its access ran out. It can no longer read or change anything.',
      };
    } else {
      phase.value = { kind: 'failed', message: message(error) };
    }
  }

  /** Gives the core the relay's grants and revocations if they changed. Returns whether they did. */
  #noteGrants(): boolean {
    const records = this.client.accountRecords();
    const text = JSON.stringify(records.grants);
    rights.value = toRights(this.client.access());
    const streamsNow = this.#readableStreams().join(',');
    if (this.#cachedStreams !== '' && streamsNow !== this.#cachedStreams) {
      // Grant's readable streams changed: drop the cached history so the next
      // visit fetches the current readable set cleanly.
      this.#cachedStreams = '';
      void this.#cache.clear();
    }
    if (text === this.#grantsSeen) return false;
    this.#grantsSeen = text;
    const changed = this.core.set_grants(text, this.client.relayNow());
    grantOrderDisputes.value = JSON.parse(this.core.disputes()) as GrantOrderDispute[];
    return changed;
  }

  /** Hands events to the core; tells the screens what changed when `live`. */
  #ingest(events: MastEvent[], live: boolean): void {
    if (events.length === 0) return;
    // A new sender or a revocation shows up in the grants first.
    const grantsChanged = this.#noteGrants();
    const result = JSON.parse(this.core.ingest(JSON.stringify(events.map(verified)))) as {
      stored: number;
      dropped: { id: string; reason: string }[];
      rules_changed: boolean;
    };
    if (!live) return;
    const dropped = new Set(result.dropped.map((d) => d.id));
    for (const event of events) {
      if (!dropped.has(event.id)) this.#emit({ kind: 'event', event: stored(event) });
    }
    if (result.rules_changed || grantsChanged) this.#emit({ kind: 'rules' });
  }

  /** Shows a write at once, before the relay echoes it back. */
  noteWritten(event: MastEvent): void {
    this.#ingest([event], true);
  }

  /** Tells the screens that what is in force may have changed with the clock. */
  tick(): void {
    this.#emit({ kind: 'rules' });
  }

  #emit(message: WatchMessage): void {
    for (const listener of this.#listeners) listener(message);
  }
}

/** An event as the core takes it. */
function verified(event: MastEvent) {
  return {
    id: event.id,
    stream: event.stream,
    sender: event.sender,
    seq: event.seq,
    received: event.received,
    slot: event.slot,
    type: event.type,
    time: event.time,
    data: event.data,
  };
}

/** An event as the local API's /watch shows it. */
function stored(event: MastEvent): StoredEvent {
  return {
    id: event.id,
    stream: event.stream,
    stream_class: event.streamClass,
    sender: event.sender,
    seq: event.seq,
    received: event.received,
    type: event.type,
    time: event.time,
    data: event.data,
    trusted: event.senderKind === 'device',
  };
}

export function toRights(access: Access): Rights {
  const rules = access.streams.find((s) => s.class === 'rules');
  return {
    addBlock: access.rules.addBlock,
    addAllow: access.rules.addAllow,
    retire: access.rules.retire,
    mapAdd: access.rules.addBlock !== null,
    mapRemove: access.rules.addAllow,
    propose: access.ownStream !== null,
    appendRules: rules?.append ?? false,
    readRules: rules?.read ?? false,
    readOthers: access.streams.some((s) => s.class === 'ext' && !s.own && s.read),
    readState: access.streams.some((s) => s.class === 'state' && s.read),
    detail: access.streams.filter((s) => s.class === 'detail' && s.read && s.device).map((s) => s.device!),
    expiresAt: access.expiresAt,
    describe: access.describe(),
  };
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sleepAbortable(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal.aborted) {
      resolve();
      return;
    }
    const timer = setTimeout(() => {
      signal.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      resolve();
    };
    signal.addEventListener('abort', onAbort, { once: true });
  });
}
