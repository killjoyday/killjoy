// The admitting side, for tests and local development: a root device written
// with the SDK's protocol layer. It creates an account on a relay, announces
// stream keys, admits clients from their pairing codes with whatever grant a
// test asks for, and revokes them again.
//
// A real account is created by a Killjoy device, which also enforces rules.
// This class enforces nothing and keeps its keys in memory. Use it to give an
// app or agent under development something to pair with.

import { type AccountBundle, BUNDLE_VERSION } from "./account-link.ts";
import { b64, equalBytes, fromB64 } from "./encoding.ts";
import { KilljoyError, RelayError } from "./errors.ts";
import { type Decoded, decodeEvent, sealEvent } from "./event.ts";
import { GrantSet } from "./grants.ts";
import { STREAM_ID, newAccountId, newEventId, newExtStreamId } from "./ids.ts";
import { AccountSecret, EncKeyPair, Identity, type StreamClass, clientIdFor, parseEncKey, parseSignKey } from "./keys.ts";
import { PairingSecret } from "./pairing.ts";
import { type FetchLike, RelayClient, type WebSocketLike } from "./relay.ts";
import {
  ALL_STREAMS,
  type ClientKind,
  type GrantPayload,
  type GrantPayloadInput,
  REVOCATION,
  STREAM_KEY,
  type StreamOp,
  grantAllows,
  personIdFor,
  signGrant,
  signPayload,
} from "./signed.ts";
import { unwrapStreamKey, wrapStreamKey } from "./stream-key.ts";

/** The first epoch of every stream, as the Rust node numbers them. */
const FIRST_EPOCH = 1;

export interface TestDeviceOptions {
  relay: string;
  /** The relay's `SIGNUP_TOKEN`, if it has one. */
  signupToken?: string | undefined;
  /** A signup ticket from the accounts service (`POST /api/tickets`), which the relay takes in place of the token. */
  signupTicket?: string | undefined;
  name?: string | undefined;
  fetch?: FetchLike | undefined;
  webSocket?: ((url: string) => WebSocketLike) | undefined;
}

/** What to grant a client being admitted. */
export interface AdmitOptions {
  /**
   * Streams the client may read, as ids or core class names (`detail` means
   * every device's detail stream). Default: `summary`.
   */
  read?: readonly string[];
  /** Streams besides its own that the client may append to. `rules` is needed for `rules.add_block` to mean anything. */
  append?: readonly string[];
  rules?: GrantPayloadInput["rules"];
  expiresAt?: number | null;
  /** Give the client an `ext` stream of its own. Default true. */
  ownStream?: boolean;
  /**
   * Leave the cut-off for version 1 grants out of the answer, as a device on
   * a build from before it was handed over does. Default false.
   */
  withoutCutOff?: boolean;
}

export interface Admitted {
  client: string;
  kind: ClientKind;
  name: string;
  grant: GrantPayload;
  /** The client's own `ext` stream, if it was given one. */
  stream: string | null;
}

interface Epoch {
  epoch: number;
  key: EncKeyPair;
}

export class TestDevice {
  readonly identity: Identity;
  readonly relay: RelayClient;
  readonly account: string;
  readonly person: string;
  /** The person's public key, base64url, which every grant for the person names. */
  readonly personKey: string;
  readonly secret: AccountSecret;
  readonly name: string;
  readonly #options: TestDeviceOptions;
  /** Every stream this device has announced, with all its epochs, oldest first. */
  readonly #keys = new Map<string, Epoch[]>();
  /** `ext` streams by owner, as published in the directory. */
  readonly #ext = new Map<string, { owner: string; name: string }>();
  /** Keeper client ids published in the directory. */
  readonly #keepers = new Set<string>();
  /**
   * The cut-off for version 1 grants, pinned from the first listing as a
   * device pins it, and handed to every client this device admits.
   */
  #firstV2: number | undefined;

  private constructor(options: TestDeviceOptions, identity: Identity, account: string, personKey: Uint8Array, secret: AccountSecret) {
    this.identity = identity;
    this.account = account;
    this.person = personIdFor(personKey);
    this.personKey = b64(personKey);
    this.secret = secret;
    this.name = options.name ?? "test device";
    this.#options = options;
    this.relay = new RelayClient({
      baseUrl: options.relay,
      identity,
      fetch: options.fetch,
      webSocket: options.webSocket,
    });
  }

  /**
   * Creates a new account whose root is a fresh device, and announces the
   * core streams' keys. The root's person key is made here, signs the root
   * grant, and is dropped, as a device does.
   */
  static async createAccount(options: TestDeviceOptions): Promise<TestDevice> {
    const identity = Identity.generate();
    // Only the Ed25519 half is used, as the person key.
    const personKey = Identity.generate();
    const device = new TestDevice(options, identity, newAccountId(), personKey.signKey, AccountSecret.generate());
    await device.relay.syncClock();
    const root = signGrant(identity, {
      v: 2,
      account: device.account,
      client: identity.client,
      sign_key: identity.signKeyB64,
      enc_key: identity.encKeyB64,
      kind: "device",
      person: device.person,
      person_key: device.personKey,
      streams: { [ALL_STREAMS]: ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
      issue: true,
      issued_at: device.relay.now(),
      expires_at: null,
      issuer: identity.client,
    }, personKey);
    await device.relay.createAccount(device.account, root, options.signupToken, options.signupTicket);
    for (const streamClass of ["summary", "rules", "state"] as const) await device.#announce(device.streamId(streamClass));
    await device.#announce(device.streamId("detail"));
    return device;
  }

  get client(): string {
    return this.identity.client;
  }

  /**
   * Adds another device of this device's person, as pairing a device would
   * (every stream, and it may issue), wraps it every key this device holds,
   * announces its own `detail` stream, and returns it.
   */
  async addDevice(name: string): Promise<TestDevice> {
    await this.syncKeys();
    const identity = Identity.generate();
    const grant = signGrant(this.identity, {
      v: 2,
      account: this.account,
      client: identity.client,
      sign_key: identity.signKeyB64,
      enc_key: identity.encKeyB64,
      kind: "device",
      person: this.person,
      person_key: this.personKey,
      streams: { [ALL_STREAMS]: ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
      issue: true,
      issued_at: this.relay.now(),
      expires_at: null,
      issuer: this.client,
    });
    await this.relay.registerGrant(this.account, grant);
    for (const [stream, epochs] of this.#keys) {
      await this.#wrap(stream, epochs, new Map([[identity.client, identity.encKey]]));
    }
    const device = new TestDevice({ ...this.#options, name }, identity, this.account, fromB64(this.personKey), this.secret);
    await device.relay.syncClock();
    await device.syncKeys();
    const detail = device.streamId("detail");
    await device.#announce(detail, device.#readers(await device.grants(), detail));
    return device;
  }

  /**
   * Gives this device an `ext` stream of its own, as a Killjoy device has, and
   * lists it with this device's name in `core/directory`, which is where
   * readers find a device's name (`docs/protocol.md`, "Names").
   */
  async publishOwnName(): Promise<void> {
    await this.syncKeys();
    const own = newExtStreamId();
    this.#ext.set(own, { owner: this.client, name: this.name });
    await this.#announce(own, this.#readers(await this.grants(), own));
    await this.publishDirectory();
  }

  /** The id of a core stream. `detail` defaults to this device's own. */
  streamId(streamClass: Exclude<StreamClass, "ext">, device?: string): string {
    return this.secret.streamId(streamClass, streamClass === "detail" ? (device ?? this.client) : undefined);
  }

  #resolve(selectors: readonly string[], grants: GrantSet): string[] {
    return selectors.flatMap((selector) => {
      if (STREAM_ID.test(selector) || selector === ALL_STREAMS) return [selector];
      if (selector === "summary" || selector === "rules" || selector === "state") return [this.streamId(selector)];
      if (selector === "detail") {
        return grants
          .clients()
          .filter((client) => grants.newestGrant(client)?.kind === "device")
          .map((client) => this.streamId("detail", client));
      }
      throw new KilljoyError("invalid_argument", `not a stream id or class: ${selector}`);
    });
  }

  /** The account's grants as the relay lists them now. */
  async grants(): Promise<GrantSet> {
    const info = await this.relay.getAccount(this.account);
    const listed = await this.relay.listGrants(this.account);
    const grants = new GrantSet(this.account, info.roots);
    if (this.#firstV2 !== undefined) grants.pinFirstV2(this.#firstV2);
    for (const { grant, registered_at } of listed.grants) grants.addGrant(grant, registered_at);
    this.#firstV2 ??= grants.firstV2();
    for (const { revocation, registered_at } of listed.revocations) grants.addRevocation(revocation, registered_at);
    return grants;
  }

  /** The relay's time for judging grants: never before the newest registration. */
  #at(grants: GrantSet): number {
    return Math.max(this.relay.now(), grants.latestRegistration());
  }

  #latest(stream: string): Epoch {
    const latest = this.#keys.get(stream)?.at(-1);
    if (!latest) throw new KilljoyError("no_stream_key", `this device holds no key of ${stream}`);
    return latest;
  }

  /** Announces a new epoch of `stream` and wraps it to this device and to `readers`. */
  async #announce(stream: string, readers: ReadonlyMap<string, Uint8Array> = new Map()): Promise<Epoch> {
    const epochs = this.#keys.get(stream) ?? [];
    const next: Epoch = { epoch: (epochs.at(-1)?.epoch ?? FIRST_EPOCH - 1) + 1, key: EncKeyPair.generate() };
    const record = signPayload(this.identity, STREAM_KEY, {
      v: 1,
      account: this.account,
      stream,
      epoch: next.epoch,
      enc_key: next.key.publicKeyB64,
      issued_at: this.relay.now(),
      issuer: this.client,
    });
    await this.relay.putStreamKey(this.account, stream, next.epoch, record);
    this.#keys.set(stream, [...epochs, next]);
    await this.#wrap(stream, [next], new Map([...readers, [this.client, this.identity.encKey]]));
    return next;
  }

  async #wrap(stream: string, epochs: readonly Epoch[], readers: ReadonlyMap<string, Uint8Array>): Promise<void> {
    for (const { epoch, key } of epochs) {
      for (const [reader, readerKey] of readers) {
        const wrapped = wrapStreamKey(key, stream, epoch, reader, readerKey);
        await this.relay.putWrappedKey(this.account, stream, epoch, reader, wrapped);
      }
    }
  }

  /**
   * Picks up streams and epochs other devices announced, such as a Rust
   * node's detail stream, when their keys were wrapped to this device.
   */
  async syncKeys(): Promise<void> {
    const grants = await this.grants();
    for (const { stream, epoch, record } of await this.relay.listStreams(this.account)) {
      const epochs = this.#keys.get(stream) ?? [];
      if (epochs.some((known) => known.epoch === epoch)) continue;
      const payload = grants.verifyStreamKey(record, this.#at(grants));
      let wrapped: string;
      try {
        wrapped = await this.relay.getWrappedKey(this.account, stream, epoch);
      } catch (error) {
        if (error instanceof RelayError && error.relayCode === "not_found") continue;
        throw error;
      }
      const key = unwrapStreamKey(this.identity, wrapped, stream, epoch);
      if (!equalBytes(key.publicKey, parseEncKey(payload.enc_key))) throw new KilljoyError("decrypt", "wrapped key is not the announced one");
      this.#keys.set(stream, [...epochs, { epoch, key }].sort((a, b) => a.epoch - b.epoch));
    }
  }

  /** Every valid client that may read `stream`, with its encryption key. */
  #readers(grants: GrantSet, stream: string, except?: string): Map<string, Uint8Array> {
    const readers = new Map<string, Uint8Array>();
    for (const client of grants.clients()) {
      if (client === except) continue;
      const grant = grants.grantAt(client, this.#at(grants));
      if (grant && grantAllows(grant, stream, "read")) readers.set(client, parseEncKey(grant.enc_key));
    }
    return readers;
  }

  /**
   * Admits the client showing `code`: reads its request from the pairing
   * mailbox, gives an app or agent a stream of its own, registers a grant,
   * wraps the keys of every stream the grant lets it read, and answers.
   * A `device` is admitted as an equal: every stream, and it may issue.
   */
  async admit(code: string, options: AdmitOptions = {}): Promise<Admitted> {
    const pairing = PairingSecret.fromCode(code);
    const request = pairing.openRequest(await this.relay.getPairingRequest(pairing.id()));
    const client = clientIdFor(parseSignKey(request.sign_key));
    const encKey = parseEncKey(request.enc_key);
    let grants = await this.grants();

    const device = request.kind === "device";
    const streams: Record<string, StreamOp[]> = {};
    const allow = (stream: string, op: StreamOp) => {
      const ops = (streams[stream] ??= []);
      if (!ops.includes(op)) ops.push(op);
    };
    let own: string | null = null;
    if (device) {
      allow(ALL_STREAMS, "append");
      allow(ALL_STREAMS, "read");
    } else {
      if (options.ownStream ?? true) {
        own = newExtStreamId();
        allow(own, "append");
        allow(own, "read");
      }
      for (const stream of this.#resolve(options.read ?? ["summary"], grants)) allow(stream, "read");
      for (const stream of this.#resolve(options.append ?? [], grants)) allow(stream, "append");
    }
    const payload: GrantPayloadInput = {
      v: 2,
      account: this.account,
      client,
      sign_key: request.sign_key,
      enc_key: request.enc_key,
      kind: request.kind,
      // A client of this device's person: no person signature needed.
      person: this.person,
      person_key: this.personKey,
      streams,
      ...(device
        ? { rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true }, issue: true }
        : options.rules === undefined
          ? {}
          : { rules: options.rules }),
      issued_at: this.relay.now(),
      expires_at: options.expiresAt ?? null,
      issuer: this.client,
    };
    const grant = signGrant(this.identity, payload);
    await this.relay.registerGrant(this.account, grant);
    grants = await this.grants();

    if (own) {
      // The new stream's key goes to its owner and to every device.
      this.#ext.set(own, { owner: client, name: request.name });
      await this.#announce(own, new Map([...this.#readers(grants, own), [client, encKey]]));
      await this.publishDirectory();
    }
    await this.syncKeys();
    const granted = grants.newestGrant(client)!;
    for (const [stream, epochs] of this.#keys) {
      if (stream !== own && grantAllows(granted, stream, "read")) await this.#wrap(stream, epochs, new Map([[client, encKey]]));
    }
    const info = await this.relay.getAccount(this.account);
    const response = pairing.sealResponse({
      relay: this.relay.baseUrl,
      account: this.account,
      person: this.person,
      grant,
      roots: info.roots,
      account_secret: this.secret.toB64(),
      ...(own === null ? {} : { ext_stream: own }),
      ...(options.withoutCutOff || this.#firstV2 === undefined ? {} : { first_v2: this.#firstV2 }),
    });
    await this.relay.putPairingResponse(pairing.id(), response);
    return { client, kind: request.kind, name: request.name, grant: granted, stream: own };
  }

  /** Publishes the `core/directory` listing the `ext` streams this device created and any keepers. */
  async publishDirectory(): Promise<void> {
    const streams = [...this.#ext].map(([stream, { owner, name }]) => ({ stream, class: "ext" as const, owner, name }));
    const keepers = [...this.#keepers];
    await this.publish(
      this.streamId("state"),
      "core/directory",
      keepers.length > 0 ? { streams, keepers } : { streams },
      { slot: "directory" },
    );
  }

  /** Creates a keeper client for this device's person, wraps all stream keys to it, publishes it in `core/directory`, and returns its v1 bundle. */
  async makeKeeperBundle(): Promise<AccountBundle> {
    await this.syncKeys();
    const keeper = Identity.generate();
    const keeperGrant = signGrant(this.identity, {
      v: 2,
      account: this.account,
      client: keeper.client,
      sign_key: keeper.signKeyB64,
      enc_key: keeper.encKeyB64,
      kind: "device",
      person: this.person,
      person_key: this.personKey,
      streams: { [ALL_STREAMS]: ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
      issue: true,
      issued_at: this.relay.now(),
      expires_at: null,
      issuer: this.client,
    });
    await this.relay.registerGrant(this.account, keeperGrant);
    for (const [stream, epochs] of this.#keys) {
      await this.#wrap(stream, epochs, new Map([[keeper.client, keeper.encKey]]));
    }
    this.#keepers.add(keeper.client);
    const grants = await this.grants();
    await this.publishDirectory();
    const bytes = keeper.toBytes();
    const signKey = b64(bytes.subarray(0, 32));
    const encKey = b64(bytes.subarray(32, 64));
    bytes.fill(0);
    keeper.zeroize();
    return {
      v: BUNDLE_VERSION,
      relay: this.relay.baseUrl,
      account: this.account,
      roots: grants.roots(),
      account_secret: this.secret.toB64(),
      person: this.person,
      ...(this.#firstV2 === undefined ? {} : { first_v2: this.#firstV2 }),
      keeper: {
        client: keeper.client,
        sign_key: signKey,
        enc_key: encKey,
        grant: keeperGrant,
      },
    };
  }

  /** Publishes an event as this device, to the newest epoch of `stream`. */
  async publish(
    stream: string,
    type: string,
    data: unknown,
    options: { slot?: string; time?: number } = {},
  ): Promise<{ id: string; seq: number; received: number }> {
    const { epoch, key } = this.#latest(stream);
    const envelope = sealEvent({
      sender: this.identity,
      stream,
      epoch,
      streamKey: key.publicKey,
      id: newEventId(this.relay.now()),
      slotKey: options.slot,
      body: { type, time: options.time ?? this.relay.now(), data },
    });
    const response = await this.relay.appendEvents(this.account, [envelope]);
    const accepted = response.accepted[0];
    if (!accepted) throw new KilljoyError("relay", `the relay rejected the event: ${response.rejected[0]?.code}`);
    return accepted;
  }

  /** Reads and verifies every event after `after`, as a device does. Events that fail are thrown, not skipped. */
  async events(after = 0): Promise<Decoded[]> {
    await this.syncKeys();
    const grants = await this.grants();
    const decoded: Decoded[] = [];
    for (;;) {
      const page = await this.relay.fetchEvents(this.account, { after });
      for (const envelope of page.events) {
        grants.verifyEvent(envelope, envelope.received ?? 0);
        const key = this.#keys.get(envelope.stream)?.find((known) => known.epoch === envelope.epoch)?.key;
        if (!key) throw new KilljoyError("no_stream_key", `no key for epoch ${envelope.epoch} of ${envelope.stream}`);
        decoded.push(decodeEvent(envelope, grants.signKey(envelope.sender)!, key));
      }
      after = page.next;
      if (!page.more) return decoded;
    }
  }

  /** Starts a new epoch of `stream`, wrapped to everyone who may still read it. */
  async rotate(stream: string): Promise<number> {
    const grants = await this.grants();
    return (await this.#announce(stream, this.#readers(grants, stream))).epoch;
  }

  /**
   * Revokes a client and, as a device does, rotates the key of every stream
   * it could read, so it can read nothing written from now on.
   */
  async revoke(client: string): Promise<void> {
    const before = await this.grants();
    const grant = before.grantAt(client, this.#at(before));
    const revocation = signPayload(this.identity, REVOCATION, {
      v: 1,
      account: this.account,
      client,
      revoked_at: this.relay.now(),
      issuer: this.client,
    });
    await this.relay.registerRevocation(this.account, revocation);
    if (!grant) return;
    for (const stream of this.#keys.keys()) {
      if (grantAllows(grant, stream, "read")) await this.rotate(stream);
    }
  }
}
