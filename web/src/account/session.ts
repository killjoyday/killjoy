// The web app's membership of the account: its identity, pairing, and the
// account's events held in the WebAssembly core.
//
// The SDK (`@killjoy/client`) holds the identity, pairs, fetches events and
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
  b64,
  EncKeyPair,
  type EventSubscription,
  fromB64,
  type KilljoyEvent,
  KilljoyClient,
  KilljoyError,
  linkIdBytes,
  type PairingCode,
  RelayError,
  SealedIndexedDbStorage,
} from '@killjoy/client';
import { accountsUrl } from 'virtual:killjoy-build';
import type { StoredEvent, WatchMessage } from '../api/types';
import { type Rights, rights } from '../state/rights';
import { browserZone } from '../lib/time';
import {
  EventCache,
  type GrantOrderDispute,
  buildCoreSetup,
  persistVerifiedBatch,
  readableStreamIds,
  syncAccountCore,
  verifiedCoreEvent,
} from './cache';
import { Account, loadCore } from './core';

export type Phase =
  | { kind: 'loading' }
  /** No account: show the join screen. */
  | { kind: 'new' }
  /** Showing a code, waiting for a device to admit this browser. */
  | { kind: 'pairing'; code: PairingCode }
  /** Waiting for the person to confirm sign-in on another device. */
  | { kind: 'signing_in'; url: string; checkCode: string | null; expiresAt: number }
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

export type { GrantOrderDispute };

/** Every such listing seen on this visit. */
export const grantOrderDisputes = signal<GrantOrderDispute[]>([]);

/** What the web app calls itself when asking to join. */
export const CLIENT_NAME = 'Web app';

const PENDING_SIGN_IN_KEY = 'killjoy.pending_sign_in';

interface PendingWebSignIn {
  id: string;
  sk: string;
  baseUrl: string;
  expiresAt: number;
}

/**
 * Returns the same-device return URL for this page when the current origin is
 * allowed by the accounts service (`https://app.killjoy.day` or loopback
 * `http://127.0.0.1:<port>`). Returns `null` on other origins.
 */
export function sameDeviceReturnUrl(loc: Location = window.location): string | null {
  if (loc.origin === 'https://app.killjoy.day') {
    return `${loc.origin}${loc.pathname || '/'}`;
  }
  if (/^http:\/\/127\.0\.0\.1:\d+$/.test(loc.origin)) {
    return `${loc.origin}${loc.pathname || '/'}`;
  }
  return null;
}

function takeReturnCode(
  loc: Location = window.location,
  hist: History = window.history,
): { link: string; code: string } | null {
  const params = new URLSearchParams(loc.search);
  const link = params.get('link');
  const code = params.get('code');
  if (!link || !code) return null;
  params.delete('link');
  params.delete('code');
  const query = params.toString();
  hist.replaceState(hist.state, '', `${loc.pathname}${query ? `?${query}` : ''}${loc.hash}`);
  return { link, code };
}

function savePendingSignIn(pending: PendingWebSignIn): void {
  sessionStorage.setItem(PENDING_SIGN_IN_KEY, JSON.stringify(pending));
}

function takePendingSignIn(): PendingWebSignIn | null {
  try {
    const raw = sessionStorage.getItem(PENDING_SIGN_IN_KEY);
    sessionStorage.removeItem(PENDING_SIGN_IN_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<PendingWebSignIn>;
    if (
      typeof parsed.id === 'string' &&
      typeof parsed.sk === 'string' &&
      typeof parsed.baseUrl === 'string' &&
      typeof parsed.expiresAt === 'number'
    ) {
      return parsed as PendingWebSignIn;
    }
    return null;
  } catch {
    return null;
  }
}

type Listener = (message: WatchMessage) => void;

/** Events taken in one go: big enough to load quickly, small enough to keep the page responsive. */
const BATCH = 500;

export class Session {
  readonly client: KilljoyClient;
  #core: Account | null = null;
  #subscription: EventSubscription | null = null;
  #listeners = new Set<Listener>();
  #pending: KilljoyEvent[] = [];
  #flushing = false;
  #grantsSeen = '';
  #cachedStreams = '';
  #liveSkippedAt: number | null = null;
  #timers: ReturnType<typeof setInterval>[] = [];
  #storage: SealedIndexedDbStorage;
  #cache: EventCache;

  private constructor(client: KilljoyClient, storage: SealedIndexedDbStorage) {
    this.client = client;
    this.#storage = storage;
    this.#cache = new EventCache(storage);
  }

  static async open(): Promise<Session> {
    const storage = new SealedIndexedDbStorage('killjoy-web-app');
    const [client] = await Promise.all([KilljoyClient.open({ storage }), loadCore()]);
    const session = new Session(client, storage);
    const returned = client.state !== 'joined' ? takeReturnCode() : null;
    if (client.state === 'joined') {
      void session.#join();
    } else if (returned) {
      void session.#completeReturnedSignIn(returned.link, returned.code);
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
   * Starts a sign-in against the accounts service.
   *
   * On same-device sign-in (default when this origin is allowlisted), saves the
   * ephemeral key in `sessionStorage` and redirects the tab to the accounts
   * service, which returns here with a single-use `?link=&code=` pair.
   * When `otherDevice` is true (or on a non-allowlisted origin), shows a check
   * code and polls until approved on another device.
   */
  async startSignIn(
    baseUrl = accountsUrl,
    options?: { otherDevice?: boolean },
  ): Promise<{ url: string; checkCode: string | null; expiresAt: number; redirected: boolean }> {
    this.#abort?.abort();
    const accounts = new AccountsClient({ baseUrl });
    const link = AccountLink.generate();
    const returnTo = options?.otherDevice ? null : sameDeviceReturnUrl();
    try {
      await accounts.createLink({
        id: link.id,
        key: link.publicKeyB64,
        name: CLIENT_NAME,
        kind: 'app',
        purpose: 'join',
        ...(returnTo ? { return: returnTo } : {}),
      });
    } catch (error) {
      link.zeroize();
      throw error;
    }
    const url = accounts.linkUrl(link.id);
    const expiresAt = Date.now() + ACCOUNT_LINK_TTL_MS;
    if (returnTo) {
      const secret = link.secretKeyBytes();
      try {
        savePendingSignIn({ id: link.id, sk: b64(secret), baseUrl, expiresAt });
      } finally {
        secret.fill(0);
        link.zeroize();
      }
      window.location.assign(url);
      return { url, checkCode: null, expiresAt, redirected: true };
    }
    const started = { url, checkCode: link.checkCode, expiresAt, redirected: false };
    phase.value = { kind: 'signing_in', url, checkCode: link.checkCode, expiresAt };
    void this.#awaitSignIn(accounts, link, expiresAt);
    return started;
  }

  async #completeReturnedSignIn(linkId: string, code: string): Promise<void> {
    const pending = takePendingSignIn();
    if (!pending || pending.id !== linkId) {
      phase.value = {
        kind: 'failed',
        message: 'This sign-in could not be completed in this tab. Try signing in again.',
      };
      return;
    }
    if (Date.now() >= pending.expiresAt) {
      phase.value = {
        kind: 'failed',
        message: 'Sign-in expired before it was finished. Try signing in again.',
      };
      return;
    }
    const secret = fromB64(pending.sk);
    const link = AccountLink.fromParts(linkIdBytes(pending.id), EncKeyPair.fromBytes(secret));
    secret.fill(0);
    try {
      const accounts = new AccountsClient({ baseUrl: pending.baseUrl });
      const box = await accounts.getLinkAnswer(link.id, code);
      const answer = link.openAnswer(box);
      if (answer.kind !== 'join') {
        phase.value = {
          kind: 'failed',
          message: 'No Killjoy account is set up yet. Set up Killjoy on a phone or computer first, then sign in here.',
        };
        return;
      }
      await this.client.joinFromBundle(answer.bundle, { name: CLIENT_NAME });
      await this.#join();
    } catch (error) {
      phase.value = { kind: 'failed', message: message(error) };
    } finally {
      link.zeroize();
    }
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
            phase.value = { kind: 'failed', message: 'Sign-in expired before it was confirmed.' };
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
          message: 'No Killjoy account is set up yet. Set up Killjoy on a phone or computer first, then sign in here.',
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
      if (error instanceof KilljoyError && error.code === 'aborted') return;
      if (error instanceof KilljoyError && error.code === 'pairing_expired') {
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
    if (!this.#core) throw new KilljoyError('not_joined', 'this browser has not joined an account');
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
      await this.client.refresh();
      online.value = true;
      lastHeard.value = Date.now();
      this.#core?.free();
      this.#core = new Account(buildCoreSetup(this.client, { zone: browserZone() }));
      this.#liveSkippedAt = null;
      rights.value = toRights(this.client.access());
      const synced = await syncAccountCore({
        client: this.client,
        core: this.#core,
        cache: this.#cache,
        batchSize: BATCH,
        onGrants: (disputes) => {
          grantOrderDisputes.value = disputes;
        },
      });
      this.#grantsSeen = JSON.stringify(this.client.accountRecords().grants);
      this.#cachedStreams = synced.streams.join(',');
      rights.value = toRights(this.client.access());
      this.#follow(synced.after);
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
            if (error instanceof KilljoyError && error.code === 'revoked') void this.#ended(error);
            else online.value = false;
          },
        );
      }, 30_000),
      setInterval(() => this.#emit({ kind: 'rules' }), 30_000),
    );
  }

  #readableStreams(): string[] {
    return readableStreamIds(this.client);
  }

  async #persist(events: readonly KilljoyEvent[], maxSeq: number, skippedAt: number): Promise<void> {
    await persistVerifiedBatch(this.#cache, events, maxSeq, skippedAt);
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
    if (error instanceof KilljoyError && error.code === 'revoked') {
      this.#core?.free();
      this.#core = null;
      rights.value = null;
      this.#cachedStreams = '';
      await this.#cache.clear();
      phase.value = {
        kind: 'revoked',
        message: 'This browser was removed from your account, or its access expired. Sign in or pair again to reconnect.',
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
  #ingest(events: KilljoyEvent[], live: boolean): void {
    if (events.length === 0) return;
    // A new sender or a revocation shows up in the grants first.
    const grantsChanged = this.#noteGrants();
    const result = JSON.parse(this.core.ingest(JSON.stringify(events.map(verifiedCoreEvent)))) as {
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
  noteWritten(event: KilljoyEvent): void {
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

/** An event as the local API's /watch shows it. */
function stored(event: KilljoyEvent): StoredEvent {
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
  const raw = error instanceof Error ? error.message : String(error);
  if (/failed to fetch|networkerror|load failed/i.test(raw)) {
    return 'Couldn’t reach Killjoy. Check your internet connection and try again.';
  }
  return raw;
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
