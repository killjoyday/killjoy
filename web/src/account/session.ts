// The web app's membership of the account: its identity, pairing, and the
// account's events held in the WebAssembly core.
//
// The SDK (`@mast/client`) holds the identity, pairs, fetches events and
// checks each one's signature against its sender's grant before decrypting
// it. The decrypted events go straight into the core and nowhere else: they
// are never logged, stored or sent. The identity and the account secret are
// kept in IndexedDB sealed under a non-extractable WebCrypto key (see
// SealedIndexedDbStorage and docs/web-app.md for what that does and doesn't
// protect against).

import { signal } from '@preact/signals';
import {
  type Access,
  type EventSubscription,
  type MastEvent,
  MastClient,
  MastError,
  type PairingCode,
  SealedIndexedDbStorage,
} from '@mast/client';
import type { StoredEvent, WatchMessage } from '../api/types';
import { type Rights, rights } from '../state/rights';
import { browserZone } from '../lib/time';
import { Account, loadCore } from './core';

export type Phase =
  | { kind: 'loading' }
  /** No account: show the join screen. */
  | { kind: 'new' }
  /** Showing a code, waiting for a device to admit this browser. */
  | { kind: 'pairing'; code: PairingCode }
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
  #timers: ReturnType<typeof setInterval>[] = [];
  #storage: SealedIndexedDbStorage;

  private constructor(client: MastClient, storage: SealedIndexedDbStorage) {
    this.client = client;
    this.#storage = storage;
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

  #abort: AbortController | null = null;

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
        }),
      );
      this.#noteGrants();
      // The backlog, in batches, then everything after it as it arrives.
      let batch: MastEvent[] = [];
      for await (const event of this.client.events()) {
        batch.push(event);
        if (batch.length >= BATCH) {
          this.#ingest(batch, false);
          batch = [];
        }
      }
      this.#ingest(batch, false);
      this.#follow();
      phase.value = { kind: 'joined', ready: true };
      this.#emit({ kind: 'rules' });
    } catch (error) {
      this.#ended(error);
    }
  }

  #follow(): void {
    this.#subscription = this.client.subscribe({
      after: this.core.cursor(),
      refreshMs: 60_000,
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
          }, 50);
        }
      },
      onDisconnect: () => {
        online.value = false;
      },
      onEnd: (error) => {
        if (error) this.#ended(error);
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
            if (error instanceof MastError && error.code === 'revoked') this.#ended(error);
            else online.value = false;
          },
        );
      }, 30_000),
      setInterval(() => this.#emit({ kind: 'rules' }), 30_000),
    );
  }

  #stop(): void {
    this.#abort?.abort();
    this.#subscription?.close();
    this.#subscription = null;
    for (const timer of this.#timers) clearInterval(timer);
    this.#timers = [];
  }

  #ended(error: unknown): void {
    this.#stop();
    if (error instanceof MastError && error.code === 'revoked') {
      rights.value = null;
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
    if (text === this.#grantsSeen) return false;
    this.#grantsSeen = text;
    return this.core.set_grants(text, this.client.relayNow());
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
