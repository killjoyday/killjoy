// The grant rules of docs/protocol.md, case by case. These are the cases the
// Rust core tests in `crates/killjoy-crypto/src/grants.rs`, so the two
// implementations are held to the same reading.

import { describe, expect, it } from "vitest";
import {
  EncKeyPair,
  GRANT,
  type GrantPayloadInput,
  GrantSet,
  Identity,
  KilljoyError,
  PERSON_CONTEXT,
  REVOCATION,
  STREAM_KEY,
  newAccountId,
  newEventId,
  newExtStreamId,
  parseSigned,
  personIdFor,
  sealEvent,
  signGrant,
  signPayload,
  b64,
  utf8,
  signedInput,
} from "../../src/protocol.ts";

/** Signs JSON as it is, without the checks `signPayload` makes, to test what a reader refuses. */
function signUnchecked(issuer: Identity, payload: object, person?: Person): string {
  const payloadB64 = b64(utf8(JSON.stringify(payload)));
  const context = (payload as { v?: number }).v === 1 ? "killjoy/grant/v1" : "killjoy/grant/v2";
  const grant = `${payloadB64}.${issuer.signB64(signedInput(context, payloadB64))}`;
  return person === undefined ? grant : `${grant}.${person.key.signB64(signedInput(PERSON_CONTEXT, payloadB64))}`;
}

/** A person: the key that signs for them when a root admits them, and the id derived from it. */
class Person {
  readonly key = Identity.generate();
  readonly id = personIdFor(this.key.signKey);
  readonly keyB64 = this.key.signKeyB64;
}

class Account {
  readonly id = newAccountId();
  readonly owner = new Person();
  readonly root = Identity.generate();
  readonly set = new GrantSet(this.id, [this.root.signKey]);

  constructor() {
    this.add(this.root, this.payload(this.root, this.root, "device"), 0, this.owner);
  }

  payload(
    subject: Identity,
    issuer: Identity,
    kind: "device" | "app" | "agent",
    person: Person = this.owner,
  ): GrantPayloadInput {
    return {
      v: 2,
      account: this.id,
      client: subject.client,
      sign_key: subject.signKeyB64,
      enc_key: subject.encKeyB64,
      kind,
      person: person.id,
      person_key: person.keyB64,
      streams: { "*": ["append", "read"] },
      // Only a device grant with every right may issue.
      ...(kind === "device" ? { rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true } } : {}),
      issue: kind === "device",
      issued_at: 0,
      issuer: issuer.client,
    };
  }

  /** Adds a grant, signed by `personSigner`'s key as well when it is given. */
  add(issuer: Identity, payload: GrantPayloadInput, at: number, personSigner?: Person): void {
    this.set.addGrant(signGrant(issuer, payload, personSigner?.key), at);
  }

  /** A new client granted by `issuer` at time `at`. */
  grant(issuer: Identity, kind: "device" | "app" | "agent", at: number): Identity {
    const client = Identity.generate();
    this.add(issuer, this.payload(client, issuer, kind), at);
    return client;
  }

  revoke(issuer: Identity, client: Identity, revokedAt: number, at: number): void {
    const payload = { v: 1, account: this.id, client: client.client, revoked_at: revokedAt, issuer: issuer.client };
    this.set.addRevocation(signPayload(issuer, REVOCATION, payload), at);
  }

  valid(client: Identity, at: number): boolean {
    return this.set.grantAt(client.client, at) !== undefined;
  }
}

function code(fn: () => unknown): string | undefined {
  try {
    fn();
  } catch (error) {
    return error instanceof KilljoyError ? error.code : `not a KilljoyError: ${String(error)}`;
  }
  return undefined;
}

describe("GrantSet", () => {
  it("root and issued grants are valid from registration", () => {
    const account = new Account();
    const device = account.grant(account.root, "device", 10);
    const app = account.grant(device, "app", 20);
    expect(account.valid(account.root, 0)).toBe(true);
    expect(account.valid(device, 9)).toBe(false);
    expect(account.valid(device, 10)).toBe(true);
    expect(account.valid(app, 19)).toBe(false);
    expect(account.valid(app, 20)).toBe(true);
    expect(account.valid(Identity.generate(), 20)).toBe(false);
  });

  it("a self-issued grant needs a root key", () => {
    const account = new Account();
    const impostor = Identity.generate();
    account.add(impostor, account.payload(impostor, impostor, "device"), 5);
    expect(account.valid(impostor, 10)).toBe(false);
  });

  it("only devices with issue may issue", () => {
    const account = new Account();
    const app = account.grant(account.root, "app", 10);
    const fromApp = account.grant(app, "app", 20);
    expect(account.valid(fromApp, 30)).toBe(false);

    const plain = Identity.generate();
    account.add(account.root, { ...account.payload(plain, account.root, "device"), issue: false }, 10);
    const fromPlain = account.grant(plain, "app", 20);
    expect(account.valid(plain, 30)).toBe(true);
    expect(account.valid(fromPlain, 30)).toBe(false);

    // An agent grant that claims `issue` isn't a grant at all.
    const pushy = Identity.generate();
    expect(code(() => account.add(account.root, { ...account.payload(pushy, account.root, "agent"), issue: true }, 10))).toBe(
      "malformed",
    );
  });

  it("only a device grant with every right may issue", () => {
    const account = new Account();
    const device = Identity.generate();
    const full = account.payload(device, account.root, "device");
    const parse = (payload: GrantPayloadInput) =>
      parseSigned(GRANT, signUnchecked(account.root, GRANT.schema.parse(payload)), account.id);
    expect(parse(full).payload.issue).toBe(true);
    // Each of these would let a narrower grant hand out wider ones.
    const narrower: GrantPayloadInput[] = [
      { ...full, kind: "agent" },
      { ...full, streams: { "*": ["append"] } },
      { ...full, rules: { add_block: { max_retire_ms: 1 }, add_allow: true, retire: true } },
      { ...full, rules: { add_allow: true, retire: true } },
      { ...full, rules: undefined },
    ];
    for (const payload of narrower) {
      expect(code(() => parse(payload))).toBe("malformed");
      // Without `issue` the same grant is fine.
      expect(parse({ ...payload, issue: false }).payload.issue).toBe(false);
    }
  });

  it("a root grant needs the person's signature", () => {
    const account = new Account();
    // A second root key, whose grant nobody signed for the person.
    const second = Identity.generate();
    const set = new GrantSet(account.id, [account.root.signKey, second.signKey]);
    set.addGrant(signGrant(second, account.payload(second, second, "device")), 1);
    expect(set.grantAt(second.client, 1)).toBeUndefined();
    set.addGrant(signGrant(second, account.payload(second, second, "device"), account.owner.key), 2);
    expect(set.grantAt(second.client, 2)).toBeDefined();
  });

  it("a root can't make a client for another person", () => {
    const account = new Account();
    const partner = new Person();
    // The root claims a phone for the partner without the partner's key.
    const phone = Identity.generate();
    account.add(account.root, account.payload(phone, account.root, "device", partner), 1);
    expect(account.valid(phone, 1)).toBe(false);
    // Nor can it put the partner's person id under its own person key:
    // the id must be derived from the key, so that grant is malformed.
    const swapped = Identity.generate();
    const payload = { ...account.payload(swapped, account.root, "device", partner), person_key: account.owner.keyB64 };
    expect(code(() => account.add(account.root, payload, 1, account.owner))).toBe("malformed");
  });

  it("a root-issued grant the person signed is valid", () => {
    const account = new Account();
    const partner = new Person();
    const phone = Identity.generate();
    account.add(account.root, account.payload(phone, account.root, "device", partner), 1, partner);
    expect(account.valid(phone, 1)).toBe(true);
    expect(account.set.grantAt(phone.client, 1)?.person).toBe(partner.id);

    // The partner's phone issues for the partner, and for nobody else.
    const app = Identity.generate();
    account.add(phone, account.payload(app, phone, "app", partner), 2);
    expect(account.valid(app, 2)).toBe(true);
    expect(account.valid(account.grant(phone, "app", 3), 3)).toBe(false);

    // A device of the owner can't admit the partner, even with the partner's signature.
    const device = account.grant(account.root, "device", 4);
    const laptop = Identity.generate();
    account.add(device, account.payload(laptop, device, "device", partner), 5, partner);
    expect(account.valid(laptop, 5)).toBe(false);
  });

  it("a second device admits an agent", () => {
    const account = new Account();
    const partner = new Person();
    const phone = Identity.generate();
    account.add(account.root, account.payload(phone, account.root, "device", partner), 1, partner);
    const laptop = Identity.generate();
    account.add(phone, account.payload(laptop, phone, "device", partner), 2);
    // The phone is lost; the laptop it admitted carries on for the partner.
    account.revoke(account.root, phone, 3, 3);
    const agent = Identity.generate();
    account.add(laptop, account.payload(agent, laptop, "agent", partner), 4);
    expect(account.valid(phone, 4)).toBe(false);
    expect(account.valid(laptop, 4)).toBe(true);
    expect(account.valid(agent, 4)).toBe(true);
  });

  it("version 1 grants count only if registered before the first version 2 grant", () => {
    const id = newAccountId();
    const root = Identity.generate();
    const set = new GrantSet(id, [root.signKey]);
    const v1 = (subject: Identity, person: string): GrantPayloadInput => ({
      v: 1,
      account: id,
      client: subject.client,
      sign_key: subject.signKeyB64,
      enc_key: subject.encKeyB64,
      kind: "device",
      person,
      streams: { "*": ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
      issue: true,
      issued_at: 0,
      issuer: root.client,
    });
    // Version 1 person ids were random; only their equality matters.
    const owner = "p_aaaaaaaaaaaaaaaaaaaaaaaaaa";
    const partner = "p_bbbbbbbbbbbbbbbbbbbbbbbbbb";
    set.addGrant(signGrant(root, v1(root, owner)), 0);
    const partnerPhone = Identity.generate();
    set.addGrant(signGrant(root, v1(partnerPhone, partner)), 1);
    // The first version 2 grant, which a version 1 root may issue for its own person.
    const laptop = Identity.generate();
    set.addGrant(signGrant(root, { ...v1(laptop, owner), v: 2 }), 10);
    // A version 1 grant registered from then on counts for nothing.
    const late = Identity.generate();
    set.addGrant(signGrant(root, v1(late, partner)), 10);
    // The partner's version 1 phone may still admit for the partner under version 2.
    const agent = Identity.generate();
    set.addGrant(
      signGrant(partnerPhone, { ...v1(agent, partner), v: 2, kind: "agent", rules: undefined, issue: false, issuer: partnerPhone.client }),
      20,
    );
    expect(set.grantAt(root.client, 30)).toBeDefined();
    expect(set.grantAt(partnerPhone.client, 30)).toBeDefined();
    expect(set.grantAt(laptop.client, 30)).toBeDefined();
    expect(set.grantAt(late.client, 30)).toBeUndefined();
    expect(set.grantAt(agent.client, 30)).toBeDefined();
  });

  describe("the cut-off for version 1 grants (second review, finding 4)", () => {
    const id = newAccountId();
    const root = Identity.generate();
    const owner = "p_aaaaaaaaaaaaaaaaaaaaaaaaaa";
    const v1 = (subject: Identity): GrantPayloadInput => ({
      v: 1,
      account: id,
      client: subject.client,
      sign_key: subject.signKeyB64,
      enc_key: subject.encKeyB64,
      kind: "device",
      person: owner,
      streams: { "*": ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
      issue: true,
      issued_at: 0,
      issuer: root.client,
    });
    const rootGrant = signGrant(root, v1(root));

    it("a backdated first version 2 grant doesn't cut off version 1 grants already held", () => {
      const set = new GrantSet(id, [root.signKey]);
      set.addGrant(rootGrant, 0);
      const phone = Identity.generate();
      set.addGrant(signGrant(root, v1(phone)), 10);
      const laptop = Identity.generate();
      set.addGrant(signGrant(root, { ...v1(laptop), v: 2 }), 5);
      expect(set.grantAt(phone.client, 40)).toBeDefined();
      expect(set.firstV2()).toBe(11);
      expect(set.takeDisputes()).toHaveLength(1);
      expect(set.takeDisputes()).toHaveLength(0);
    });

    it("a pinned cut-off doesn't move later, so an invented version 1 grant doesn't count", () => {
      const laptop = Identity.generate();
      const first = signGrant(root, { ...v1(laptop), v: 2 });
      const invented = Identity.generate();
      const pinned = new GrantSet(id, [root.signKey]);
      pinned.pinFirstV2(30);
      pinned.addGrant(rootGrant, 0);
      pinned.addGrant(signGrant(root, v1(invented)), 40);
      pinned.addGrant(first, 50);
      expect(pinned.firstV2()).toBe(30);
      expect(pinned.grantAt(invented.client, 60)).toBeUndefined();
      expect(pinned.takeDisputes()).toHaveLength(1);
      // Unpinned, as on a client joining now, the relay's order goes.
      const fresh = new GrantSet(id, [root.signKey]);
      fresh.addGrant(rootGrant, 0);
      fresh.addGrant(signGrant(root, v1(invented)), 40);
      fresh.addGrant(first, 50);
      expect(fresh.firstV2()).toBe(50);
      expect(fresh.grantAt(invented.client, 60)).toBeDefined();
    });
  });

  it("person keys and names are checked by version", () => {
    const account = new Account();
    const app = Identity.generate();
    const payload = GRANT.schema.parse(account.payload(app, account.root, "app"));
    const parse = (value: string) => parseSigned(GRANT, value, account.id);
    const other = new Person();
    expect(parse(signUnchecked(account.root, payload, account.owner)).personSigned).toBe(true);
    expect(parse(signUnchecked(account.root, payload)).personSigned).toBe(false);
    // A version 2 grant has no name.
    expect(code(() => parse(signUnchecked(account.root, { ...payload, name: "Pixel" })))).toBe("malformed");
    // The person signature is by the key in the grant.
    expect(code(() => parse(signUnchecked(account.root, payload, other)))).toBe("malformed");
    // The person id is derived from the key.
    expect(code(() => parse(signUnchecked(account.root, { ...payload, person: other.id })))).toBe("malformed");
    // Without a person key there is nothing to sign with.
    const { person_key: _, ...keyless } = payload;
    expect(parse(signUnchecked(account.root, keyless)).payload.person_key).toBeUndefined();
    expect(code(() => parse(signUnchecked(account.root, keyless, account.owner)))).toBe("malformed");
    // Version 1 has neither a person key nor a person signature, and its name is ignored.
    const v1 = { ...keyless, v: 1, name: "Pixel" };
    expect(parse(signUnchecked(account.root, v1)).payload).not.toHaveProperty("name");
    expect(code(() => parse(signUnchecked(account.root, { ...v1, person_key: account.owner.keyB64 })))).toBe("malformed");
    expect(code(() => parse(signUnchecked(account.root, v1, account.owner)))).toBe("malformed");
    // Each version is signed under its own context.
    const v2 = signUnchecked(account.root, payload);
    const v1Signed = `${v2.split(".")[0]}.${account.root.signB64(signedInput("killjoy/grant/v1", v2.split(".")[0]!))}`;
    expect(code(() => account.set.addGrant(v1Signed, 10))).toBe("bad_signature");
  });

  it("grants expire", () => {
    const account = new Account();
    const app = Identity.generate();
    account.add(account.root, { ...account.payload(app, account.root, "app"), expires_at: 100 }, 10);
    expect(account.valid(app, 99)).toBe(true);
    expect(account.valid(app, 100)).toBe(false);
  });

  it("grants issued before the issuer expired stay valid", () => {
    const account = new Account();
    const device = Identity.generate();
    account.add(account.root, { ...account.payload(device, account.root, "device"), expires_at: 100 }, 10);
    const early = account.grant(device, "app", 50);
    const late = account.grant(device, "app", 100);
    expect(account.valid(early, 500)).toBe(true);
    expect(account.valid(late, 500)).toBe(false);
  });

  it("chains are at most four long", () => {
    const account = new Account();
    const second = account.grant(account.root, "device", 1);
    const third = account.grant(second, "device", 2);
    const fourth = account.grant(third, "device", 3);
    const fifth = account.grant(fourth, "device", 4);
    expect(account.valid(fourth, 10)).toBe(true);
    expect(account.valid(fifth, 10)).toBe(false);
  });

  it("revocation ends a grant but not the grants it issued before", () => {
    const account = new Account();
    const device = account.grant(account.root, "device", 10);
    const before = account.grant(device, "app", 20);
    account.revoke(account.root, device, 30, 30);
    const after = account.grant(device, "app", 40);
    expect(account.valid(device, 29)).toBe(true);
    expect(account.valid(device, 30)).toBe(false);
    expect(account.valid(before, 100)).toBe(true);
    expect(account.valid(after, 100)).toBe(false);
    // A grant registered in the same millisecond as the revocation counts as after it.
    const same = account.grant(device, "app", 30);
    expect(account.valid(same, 100)).toBe(false);
  });

  it("a revocation takes effect when it is registered", () => {
    const account = new Account();
    const device = account.grant(account.root, "device", 10);
    // A later `revoked_at` doesn't put it off.
    account.revoke(account.root, device, 1_000, 30);
    expect(account.valid(device, 29)).toBe(true);
    expect(account.valid(device, 30)).toBe(false);
  });

  it("a backdated revocation does not reach into the past", () => {
    const account = new Account();
    const device = account.grant(account.root, "device", 10);
    const between = account.grant(device, "app", 20);
    // `revoked_at` before the app was admitted decides nothing: what the
    // device did while it was valid stands.
    account.revoke(account.root, device, 15, 30);
    expect(account.valid(device, 15)).toBe(true);
    expect(account.valid(device, 29)).toBe(true);
    expect(account.valid(device, 30)).toBe(false);
    expect(account.valid(between, 100)).toBe(true);
  });

  it("only a root may revoke or re-grant a root", () => {
    const account = new Account();
    const device = account.grant(account.root, "device", 1);
    // A device that may issue can't revoke the root.
    account.revoke(device, account.root, 2, 2);
    expect(account.valid(account.root, 3)).toBe(true);
    // Nor can it replace the root's grant with a narrower one.
    account.add(device, { ...account.payload(account.root, device, "device"), rules: undefined, issue: false }, 4);
    expect(account.set.grantAt(account.root.client, 5)?.issue).toBe(true);
    // The root can still revoke the device.
    account.revoke(account.root, device, 6, 6);
    expect(account.valid(device, 6)).toBe(false);
  });

  it("revocations from clients that may not issue are ignored", () => {
    const account = new Account();
    const device = account.grant(account.root, "device", 10);
    const app = account.grant(account.root, "app", 10);
    account.revoke(app, device, 20, 20);
    expect(account.valid(device, 100)).toBe(true);
  });

  it("a revoked device cannot revoke afterwards", () => {
    const account = new Account();
    const a = account.grant(account.root, "device", 10);
    const b = account.grant(account.root, "device", 10);
    account.revoke(account.root, a, 20, 20);
    account.revoke(a, b, 30, 30);
    expect(account.valid(b, 100)).toBe(true);
  });

  it("devices revoking each other resolve by registration order", () => {
    const account = new Account();
    const a = account.grant(account.root, "device", 10);
    const b = account.grant(account.root, "device", 10);
    account.revoke(a, b, 20, 20);
    account.revoke(b, a, 21, 21);
    expect(account.valid(b, 100)).toBe(false);
    expect(account.valid(a, 100)).toBe(true);
  });

  it("the newest valid grant wins", () => {
    const account = new Account();
    const app = Identity.generate();
    const stream = newExtStreamId();
    account.add(account.root, { ...account.payload(app, account.root, "app"), issued_at: 1 }, 10);
    account.add(
      account.root,
      { ...account.payload(app, account.root, "app"), issued_at: 2, streams: { [stream]: ["append"] }, expires_at: 100 },
      20,
    );
    expect(account.set.grantAt(app.client, 15)?.issued_at).toBe(1);
    expect(account.set.grantAt(app.client, 20)?.issued_at).toBe(2);
    // Once the newer one expires the older one applies again.
    expect(account.set.grantAt(app.client, 100)?.issued_at).toBe(1);
    expect(account.set.newestGrant(app.client)?.issued_at).toBe(2);
  });

  it("grants from unknown issuers or with bad signatures are refused", () => {
    const account = new Account();
    const stranger = Identity.generate();
    const client = Identity.generate();
    const fromStranger = signPayload(stranger, GRANT, account.payload(client, stranger, "app"));
    expect(code(() => account.set.addGrant(fromStranger, 10))).toBe("unknown_issuer");

    // Signed by someone other than the named issuer.
    const payload = account.payload(client, account.root, "app");
    const forged = signPayload(stranger, GRANT, { ...payload, issuer: stranger.client });
    const [, sig] = forged.split(".");
    const real = signPayload(account.root, GRANT, payload);
    expect(code(() => account.set.addGrant(`${real.split(".")[0]}.${sig}`, 10))).toBe("bad_signature");

    expect(code(() => new GrantSet(newAccountId(), [account.root.signKey]).addGrant(real, 10))).toBe("wrong_account");
    expect(code(() => account.set.addGrant("not-signed", 10))).toBe("malformed");
    expect(code(() => account.set.addGrant(signPayload(account.root, GRANT, { ...payload, v: 3 }), 10))).toBe(
      "unsupported_version",
    );
    // A grant can't be passed off as a revocation: the contexts differ.
    expect(code(() => account.set.addRevocation(real, 10))).toBe("malformed");
    // A client id that isn't derived from the key next to it.
    expect(
      code(() => signPayload(account.root, GRANT, { ...payload, client: account.root.client })),
    ).toBe("client_mismatch");
    expect(code(() => signPayload(stranger, GRANT, payload))).toBe("invalid_argument");
  });

  it("events need a grant that allows append", () => {
    const account = new Account();
    const stream = newExtStreamId();
    const other = newExtStreamId();
    const key = EncKeyPair.generate();
    const app = Identity.generate();
    account.add(
      account.root,
      { ...account.payload(app, account.root, "app"), streams: { [stream]: ["append"] }, expires_at: 100 },
      10,
    );
    const seal = (sender: Identity, to: string) =>
      sealEvent({
        sender,
        stream: to,
        epoch: 1,
        streamKey: key.publicKey,
        id: newEventId(50),
        body: { type: "app.test/ping", time: 50, data: {} },
      });
    const envelope = seal(app, stream);
    expect(account.set.verifyEvent(envelope, 50).client).toBe(app.client);
    expect(code(() => account.set.verifyEvent(envelope, 9))).toBe("not_authorized");
    expect(code(() => account.set.verifyEvent(envelope, 100))).toBe("not_authorized");
    expect(code(() => account.set.verifyEvent(seal(app, other), 50))).toBe("not_authorized");
    expect(code(() => account.set.verifyEvent({ ...envelope, epoch: 2 }, 50))).toBe("bad_signature");
    expect(code(() => account.set.verifyEvent(seal(Identity.generate(), stream), 50))).toBe("not_authorized");
  });

  it("stream key records need an issuing device", () => {
    const account = new Account();
    const device = account.grant(account.root, "device", 10);
    const app = account.grant(device, "app", 10);
    const stream = newExtStreamId();
    const record = (issuer: Identity) =>
      signPayload(issuer, STREAM_KEY, {
        v: 1,
        account: account.id,
        stream,
        epoch: 1,
        enc_key: EncKeyPair.generate().publicKeyB64,
        issued_at: 10,
        issuer: issuer.client,
      });
    expect(account.set.verifyStreamKey(record(device), 20).stream).toBe(stream);
    expect(code(() => account.set.verifyStreamKey(record(app), 20))).toBe("not_authorized");
    expect(code(() => account.set.verifyStreamKey(record(Identity.generate()), 20))).toBe("not_authorized");
    account.revoke(account.root, device, 30, 30);
    expect(code(() => account.set.verifyStreamKey(record(device), 30))).toBe("not_authorized");
  });

  it("a revoked device's stream key records still read what was sealed to them", () => {
    const account = new Account();
    const device = account.grant(account.root, "device", 10);
    const app = account.grant(device, "app", 10);
    const stream = newExtStreamId();
    const record = (issuer: Identity) =>
      signPayload(issuer, STREAM_KEY, {
        v: 1,
        account: account.id,
        stream,
        epoch: 2,
        enc_key: EncKeyPair.generate().publicKeyB64,
        issued_at: 20,
        issuer: issuer.client,
      });
    const made = record(device);
    account.revoke(account.root, device, 30, 30);
    expect(code(() => account.set.verifyStreamKey(made, 30))).toBe("not_authorized");
    expect(account.set.verifyStreamKeyToRead(made).epoch).toBe(2);
    expect(code(() => account.set.verifyStreamKeyToRead(record(app)))).toBe("not_authorized");
    expect(code(() => account.set.verifyStreamKeyToRead(record(Identity.generate())))).toBe("not_authorized");
    const [payload] = made.split(".");
    const forged = `${payload}.${record(app).split(".")[1]}`;
    expect(() => account.set.verifyStreamKeyToRead(forged)).toThrow();
  });
});
