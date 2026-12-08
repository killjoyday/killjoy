// Every file in testdata/vectors, which the Rust core generates. For each
// value the SDK both checks what Rust produced (verifies, decrypts) and
// reproduces it from the inputs (ids, derivations, signing inputs,
// signatures, and ciphertexts where the vector fixes the randomness).

import { chacha20poly1305 } from "@noble/ciphers/chacha.js";
import { describe, expect, it } from "vitest";
import {
  AccountLink,
  AccountSecret,
  CORE_EVENTS,
  EncKeyPair,
  Envelope,
  GRANT,
  GrantSet,
  Identity,
  KEYWRAP_CONTEXT,
  PERSON_CONTEXT,
  PairingSecret,
  REVOCATION,
  STREAM_KEY,
  type SignedKind,
  authHeaders,
  b64,
  concat,
  clientIdFor,
  decodeEvent,
  eventAad,
  eventSigningInput,
  fromB64,
  fromUtf8,
  hkdf32,
  keywrapAad,
  linkCheckCode,
  linkIdBytes,
  mayHaveSlot,
  openEvent,
  openLinkAnswer,
  openLinkBundle,
  parseSigned,
  personIdFor,
  requestSigningInput,
  sealEvent,
  sealLinkAnswer,
  sealLinkBundle,
  sha256B64,
  signPayload,
  signRequest,
  signWebSocketRequest,
  signGrant,
  signedInput,
  streamIdInput,
  stripAuthQuery,
  ulid,
  unwrapStreamKey,
  utf8,
  verifyEvent,
  verifyRequest,
  verifySignatureB64,
  verifySigned,
  wrapStreamKey,
} from "../../src/protocol.ts";
import {
  ALL_VECTORS,
  type VectorClient,
  accountLinkVectors,
  derivation,
  event,
  eventUnslotted,
  grants,
  identityOf,
  pairing,
  request,
  streamKey,
} from "../support/vectors.ts";

interface SignedVector {
  payload: unknown;
  payload_b64: string;
  signing_input: string;
  sig: string;
  signer_key: string;
  value: string;
  /** Set on a grant the person signed too. */
  person_key?: string;
  person_signing_input?: string;
  person_sig?: string;
}

/** Checks a signed value and reproduces it byte for byte from its payload. */
function checkSigned<T extends { v: number; account: string; issuer: string }, In>(
  kind: SignedKind<T, In>,
  vector: SignedVector,
  account: string,
  issuer: Identity,
): T {
  const personSig = vector.person_sig === undefined ? "" : `.${vector.person_sig}`;
  expect(vector.value).toBe(`${vector.payload_b64}.${vector.sig}${personSig}`);
  const signed = parseSigned(kind, vector.value, account);
  expect(signedInput(kind.context(signed.payload), vector.payload_b64)).toBe(vector.signing_input);
  verifySigned(kind, signed, fromB64(vector.signer_key));
  expect(signed.payload).toEqual(vector.payload);
  expect(signed.personSigned).toBe(vector.person_sig !== undefined);
  if (vector.person_sig === undefined) {
    // The same payload, serialized and signed here, is the same bytes.
    expect(signPayload(issuer, kind, vector.payload as In)).toBe(vector.value);
  } else {
    checkPersonSig(vector);
  }
  return signed.payload;
}

/** Checks the person signature of a grant vector against its own public fields. */
function checkPersonSig(vector: SignedVector): void {
  expect(signedInput(PERSON_CONTEXT, vector.payload_b64)).toBe(vector.person_signing_input);
  expect(
    verifySignatureB64(fromB64(vector.person_key!), utf8(vector.person_signing_input!), vector.person_sig!),
  ).toBe(true);
}

function checkClient(client: VectorClient): Identity {
  const identity = identityOf(client);
  expect(identity.signKeyB64).toBe(client.sign_key);
  expect(identity.encKeyB64).toBe(client.enc_key);
  expect(identity.client).toBe(client.client);
  expect(clientIdFor(fromB64(client.sign_key))).toBe(client.client);
  expect(Identity.fromBytes(identity.toBytes()).client).toBe(client.client);
  return identity;
}

describe("derivation.json", () => {
  it("derives core stream ids from the account secret", () => {
    const secret = AccountSecret.fromB64(derivation.account_secret);
    for (const stream of derivation.streams) {
      const streamClass = stream.class as "summary" | "rules" | "state" | "detail";
      expect(streamIdInput(streamClass, stream.owner ?? undefined)).toBe(stream.input);
      expect(secret.streamId(streamClass, stream.owner ?? undefined)).toBe(stream.id);
    }
    expect(derivation.streams.map((s) => s.class)).toEqual(["summary", "rules", "state", "detail"]);
  });

  it("derives the client's keys and id", () => {
    checkClient(derivation.client);
  });

  it("derives slots", () => {
    const { slot } = derivation;
    expect(b64(hkdf32(fromB64(slot.sign_seed), "killjoy/slot/v1"))).toBe(slot.slot_secret);
    const identity = identityOf(derivation.client);
    expect(b64(identity.slotSecret())).toBe(slot.slot_secret);
    expect(identity.slot(slot.logical_key)).toBe(slot.slot);
  });

  it("builds event ids", () => {
    const { time, randomness, id } = derivation.event_id;
    expect(ulid(time, fromB64(randomness))).toBe(id);
  });
});

describe.each([
  ["event.json", event as typeof eventUnslotted & { slot_key?: string }],
  ["event_unslotted.json", eventUnslotted as typeof eventUnslotted & { slot_key?: string }],
])("%s", (_name, vector) => {
  const sender = identityOf(vector.sender);
  const key = EncKeyPair.fromBytes(fromB64(vector.stream_key.secret));
  const envelope = vector.envelope as typeof vector.envelope & { slot?: string };

  it("has the sender and stream key it says", () => {
    checkClient(vector.sender);
    expect(key.publicKeyB64).toBe(vector.stream_key.public);
  });

  it("rebuilds the associated data and the signing input", () => {
    const { id, stream, sender: from, epoch, slot } = envelope;
    expect(eventAad(id, stream, from, epoch, slot)).toBe(vector.aad);
    expect(sha256B64(fromB64(envelope.body))).toBe(vector.body_sha256);
    expect(eventSigningInput(envelope, vector.body_sha256)).toBe(vector.signing_input);
    expect(slot).toBe(vector.slot_key === undefined ? undefined : sender.slot(vector.slot_key));
  });

  it("verifies and opens what Rust sealed", () => {
    expect(verifySignatureB64(fromB64(vector.signer_key), utf8(vector.signing_input), vector.sig)).toBe(true);
    verifyEvent(envelope, sender.signKey);
    const body = openEvent(envelope, key);
    expect(body).toEqual(JSON.parse(vector.plaintext));
    expect(JSON.stringify(body)).toBe(vector.plaintext);
    expect(decodeEvent(envelope, sender.signKey, key).body).toEqual(body);
  });

  it("reproduces the envelope from the same inputs", () => {
    const sealed = sealEvent({
      sender,
      stream: envelope.stream,
      epoch: envelope.epoch,
      streamKey: fromB64(vector.stream_key.public),
      id: envelope.id,
      slotKey: vector.slot_key,
      body: JSON.parse(vector.plaintext),
      ikmE: fromB64(vector.ikm_e),
    });
    expect(sealed).toEqual(envelope);
  });

  it("refuses a tampered envelope", () => {
    const other = Identity.generate();
    expect(() => verifyEvent(envelope, other.signKey)).toThrowError(/does not match the signing key/);
    expect(() => verifyEvent({ ...envelope, epoch: envelope.epoch + 1 }, sender.signKey)).toThrowError(
      "signature does not verify",
    );
    expect(() => verifyEvent({ ...envelope, slot: sender.slot("other") }, sender.signKey)).toThrowError(
      "signature does not verify",
    );
    // Even with the signature ignored, the body is bound to its envelope.
    expect(() => openEvent({ ...envelope, epoch: envelope.epoch + 1 }, key)).toThrowError("could not decrypt");
    expect(() => openEvent(envelope, EncKeyPair.generate())).toThrowError("could not decrypt");
    // `seq` and `received` are the relay's and are not signed.
    verifyEvent({ ...envelope, seq: 7, received: 1 }, sender.signKey);
  });
});

describe("event.json cases", () => {
  it("refuses every malformed envelope", () => {
    expect(event.malformed_envelopes.length).toBeGreaterThan(0);
    Envelope.parse(event.envelope);
    for (const { label, envelope } of event.malformed_envelopes) {
      expect(() => Envelope.parse(envelope), label).toThrow();
    }
  });

  it("agrees on which types may carry a slot", () => {
    for (const { type, may_have_slot } of event.slot_types) expect(mayHaveSlot(type), type).toBe(may_have_slot);
  });

  it("carries a valid heartbeat", () => {
    const body = JSON.parse(event.plaintext);
    expect(body.type).toBe("core/heartbeat");
    expect(CORE_EVENTS["core/heartbeat"].parse(body.data)).toEqual(body.data);
  });
});

type GrantAccount = Pick<typeof grants, "account" | "roots" | "first_v2" | "grants" | "revocations" | "checks"> & {
  clients: Record<string, VectorClient>;
};

// grants.json has two accounts: one made under grant version 2, and one made
// under version 1 and upgraded, whose late version 1 grant must not count.
describe.each([
  ["version 2", grants as unknown as GrantAccount],
  ["version 1, upgraded", grants.version_1 as unknown as GrantAccount],
])("grants.json, %s", (_name, vectors) => {
  const clients = vectors.clients;
  const byClient = new Map(Object.values(clients).map((c) => [c.client, identityOf(c)]));
  const rootClient = Object.values(clients).find((c) => vectors.roots.includes(c.sign_key));

  it("describes its clients", () => {
    for (const client of Object.values(clients)) checkClient(client);
    expect(vectors.roots).toEqual([rootClient!.sign_key]);
  });

  it("verifies and reproduces every grant and revocation", () => {
    for (const grant of vectors.grants as SignedVector[] & typeof vectors.grants) {
      const payload = checkSigned(GRANT, grant, vectors.account, byClient.get(grant.payload.issuer)!);
      expect(payload.client).toBe(clients[grant.client]!.client);
    }
    for (const revocation of vectors.revocations) {
      checkSigned(REVOCATION, revocation, vectors.account, byClient.get(revocation.payload.issuer)!);
    }
  });

  it("reaches the expected result for every check", () => {
    const set = new GrantSet(vectors.account, vectors.roots);
    for (const grant of vectors.grants) set.addGrant(grant.value, grant.registered_at);
    for (const revocation of vectors.revocations) set.addRevocation(revocation.value, revocation.registered_at);
    const byLabel = new Map(vectors.grants.map((grant) => [grant.label, grant.payload_b64]));
    // Every reader takes every listed grant in, a recasting one too, so all
    // learn the same cut-off for version 1 grants.
    expect(set.firstV2()).toBe(vectors.first_v2);
    expect(vectors.checks.length).toBeGreaterThan(0);
    for (const check of vectors.checks) {
      const applies = set.grantAt(check.client, check.at);
      const label = `${check.label} at ${check.at}`;
      expect(applies !== undefined, label).toBe(check.valid);
      // The grant that applies is the one the vector names, byte for byte.
      const expected = check.grant === null ? undefined : JSON.parse(fromUtf8(fromB64(byLabel.get(check.grant)!)));
      expect(applies, label).toEqual(expected);
    }
  });
});

describe("grants.json persons and malformed grants", () => {
  it("derives each person id from its key, and signs as Rust does", () => {
    for (const person of Object.values(grants.persons)) {
      const key = Identity.fromSeeds(fromB64(person.seed), new Uint8Array(32));
      expect(key.signKeyB64).toBe(person.person_key);
      expect(personIdFor(fromB64(person.person_key))).toBe(person.person);
    }
    // The root grant, signed here by the root and the person, is the same bytes.
    const root = grants.grants[0]!;
    const rootIdentity = identityOf(grants.clients.root);
    const person = Identity.fromSeeds(fromB64(grants.persons.root.seed), new Uint8Array(32));
    expect(signGrant(rootIdentity, root.payload as never, person)).toBe(root.value);
  });

  it("refuses every malformed grant", () => {
    expect(grants.malformed_grants.length).toBeGreaterThan(0);
    for (const grant of grants.malformed_grants as SignedVector[] & typeof grants.malformed_grants) {
      // The signatures are fine; the grant itself is not.
      expect(verifySignatureB64(fromB64(grant.signer_key), utf8(grant.signing_input), grant.sig), grant.label).toBe(true);
      if (grant.person_signing_input !== undefined) checkPersonSig(grant);
      expect(() => parseSigned(GRANT, grant.value, grants.account), grant.label).toThrowError(/malformed/);
      const set = new GrantSet(grants.account, grants.roots);
      set.addGrant(grants.grants[0]!.value, grants.grants[0]!.registered_at);
      expect(() => set.addGrant(grant.value, 0), grant.label).toThrowError(/malformed/);
    }
  });
});

describe("request.json", () => {
  const client = identityOf(request.client);

  it("signs header requests", () => {
    checkClient(request.client);
    for (const r of request.requests) {
      const body = utf8(r.body);
      expect(sha256B64(body)).toBe(r.body_sha256);
      expect(requestSigningInput(r.method, r.path_and_query, r.time, r.body_sha256)).toBe(r.signing_input);
      expect(verifySignatureB64(fromB64(r.signer_key), utf8(r.signing_input), r.sig)).toBe(true);
      const auth = signRequest(client, r.method, r.path_and_query, r.time, body);
      expect(auth.signature).toBe(r.sig);
      expect(authHeaders(auth)).toEqual(r.headers);
      verifyRequest(auth, client.signKey, r.method, r.path_and_query, body, r.time + 60_000);
      expect(() => verifyRequest(auth, client.signKey, r.method, r.path_and_query, body, r.time + 301_000)).toThrow();
      expect(() => verifyRequest(auth, client.signKey, "PUT", r.path_and_query, body, r.time)).toThrowError(
        "signature does not verify",
      );
    }
  });

  it("signs WebSocket upgrades in the query", () => {
    for (const r of request.websocket_requests) {
      expect(requestSigningInput("GET", r.path_and_query, r.time, r.body_sha256)).toBe(r.signing_input);
      expect(signWebSocketRequest(client, r.path_and_query, r.time)).toBe(r.sent_path_and_query);
      const stripped = stripAuthQuery(r.sent_path_and_query);
      expect(stripped.pathAndQuery).toBe(r.path_and_query);
      expect(stripped.auth).toEqual({
        client: r.query.killjoy_client,
        time: Number(r.query.killjoy_time),
        signature: r.query.killjoy_sig,
      });
      verifyRequest(stripped.auth, client.signKey, "GET", stripped.pathAndQuery, new Uint8Array(), r.time);
    }
  });
});

describe("stream_key.json", () => {
  const issuer = identityOf(streamKey.issuer);
  const reader = identityOf(streamKey.reader);
  const key = EncKeyPair.fromBytes(fromB64(streamKey.stream_key.secret));

  it("verifies and reproduces the record", () => {
    checkClient(streamKey.issuer);
    checkClient(streamKey.reader);
    expect(key.publicKeyB64).toBe(streamKey.stream_key.public);
    const payload = checkSigned(STREAM_KEY, streamKey.record, streamKey.account, issuer);
    expect(payload).toMatchObject({ stream: streamKey.stream, epoch: streamKey.epoch, enc_key: key.publicKeyB64 });
  });

  it("is accepted from an issuing device and refused from anyone else", () => {
    const set = new GrantSet(grants.account, grants.roots);
    for (const grant of grants.grants) set.addGrant(grant.value, grant.registered_at);
    for (const revocation of grants.revocations) set.addRevocation(revocation.value, revocation.registered_at);
    // The issuer is the device of grants.json, valid until it is revoked.
    const { issued_at } = streamKey.record.payload;
    expect(set.verifyStreamKey(streamKey.record.value, issued_at).enc_key).toBe(key.publicKeyB64);
    expect(() => set.verifyStreamKey(streamKey.record.value, issued_at + 60_000)).toThrowError(/no valid grant/);
    // Judged as Rust judged it: one to encrypt to until the issuer's
    // revocation, and one to read under after it.
    expect(streamKey.checks.length).toBeGreaterThan(0);
    for (const check of streamKey.checks) {
      const passes = (judge: () => unknown) => {
        try {
          judge();
          return true;
        } catch {
          return false;
        }
      };
      const valid =
        check.use === "read"
          ? passes(() => set.verifyStreamKeyToRead(streamKey.record.value))
          : passes(() => set.verifyStreamKey(streamKey.record.value, check.at!));
      expect({ ...check, valid }).toEqual(check);
    }
  });

  it("unwraps what Rust wrapped and reproduces it", () => {
    const { wrap } = streamKey;
    expect(wrap.info).toBe(KEYWRAP_CONTEXT);
    expect(keywrapAad(streamKey.stream, streamKey.epoch, reader.client)).toBe(wrap.aad);
    // The wrapped plaintext is the clamped private key.
    expect(b64(key.toBytes())).toBe(wrap.plaintext);
    const unwrapped = unwrapStreamKey(reader, wrap.wrapped, streamKey.stream, streamKey.epoch);
    expect(unwrapped.publicKeyB64).toBe(streamKey.stream_key.public);
    expect(b64(unwrapped.toBytes())).toBe(wrap.plaintext);
    expect(
      wrapStreamKey(key, streamKey.stream, streamKey.epoch, reader.client, reader.encKey, fromB64(wrap.ikm_e)),
    ).toBe(wrap.wrapped);
    expect(() => unwrapStreamKey(reader, wrap.wrapped, streamKey.stream, streamKey.epoch + 1)).toThrowError(
      "could not decrypt",
    );
    expect(() => unwrapStreamKey(issuer, wrap.wrapped, streamKey.stream, streamKey.epoch)).toThrowError(
      "could not decrypt",
    );
  });
});

describe("pairing.json", () => {
  const secret = PairingSecret.fromBytes(fromB64(pairing.secret));

  it("derives the code, the mailbox id and the key", () => {
    expect(secret.code()).toBe(pairing.code);
    expect(secret.id()).toBe(pairing.id);
    expect(b64(secret.key())).toBe(pairing.key);
    expect(PairingSecret.fromCode(pairing.code).id()).toBe(pairing.id);
    const typed = `${pairing.code.slice(0, 4).toUpperCase()}-${pairing.code.slice(4, 8)} ${pairing.code.slice(8)}`;
    expect(PairingSecret.fromCode(typed).id()).toBe(pairing.id);
    expect(PairingSecret.fromCode(secret.formattedCode()).id()).toBe(pairing.id);
    expect(() => PairingSecret.fromCode(pairing.code.slice(0, 15))).toThrow();
    expect(() => PairingSecret.fromCode("0000000000000000")).toThrow();
  });

  // The `invite` section is the invitation of another person, which only
  // devices make and answer, so the SDK has no part in it.

  it("opens and reproduces both boxes", () => {
    const request = secret.openRequest(pairing.request.box);
    expect(JSON.stringify(request)).toBe(pairing.request.plaintext);
    expect(secret.sealRequest(request, fromB64(pairing.request.nonce))).toBe(pairing.request.box);
    const response = secret.openResponse(pairing.response.box);
    expect(JSON.stringify(response)).toBe(pairing.response.plaintext);
    expect(secret.sealResponse(response, fromB64(pairing.response.nonce))).toBe(pairing.response.box);
    expect(() => PairingSecret.generate().openRequest(pairing.request.box)).toThrowError("could not decrypt");
    // A request box doesn't parse as a response.
    expect(() => secret.openResponse(pairing.request.box)).toThrowError(/malformed/);
  });

  // docs/security.md, question F: the answer carries the admitting device's
  // cut-off. Builds on either side of it still pair.
  it("reads an answer with no cut-off, and ignores fields it doesn't know", () => {
    const response = secret.openResponse(pairing.response.box);
    expect(response.first_v2).toBe(1_796_100_000_000);
    // From a device on a build before the cut-off was handed over.
    const { first_v2: _, ...older } = response;
    expect(secret.openResponse(secret.sealResponse(older)).first_v2).toBeUndefined();
    // A build before it read the newer answer as this one reads a field from
    // a build after it: by leaving it out.
    const nonce = new Uint8Array(12);
    const sealed = chacha20poly1305(secret.key(), nonce).encrypt(utf8(JSON.stringify({ ...response, later_field: 1 })));
    const later = secret.openResponse(b64(concat(nonce, sealed)));
    expect(later).toEqual(response);
  });
});

describe("account_link*.json", () => {
  it("finds at least one account_link vector file", () => {
    expect(accountLinkVectors.length).toBeGreaterThan(0);
  });

  describe.each(accountLinkVectors)("%s", (_name, vector) => {
    const { link } = vector;
    const idBytes = linkIdBytes(link.id);
    const deviceKey = EncKeyPair.fromBytes(fromB64(link.device_sk));
    const pageKey = EncKeyPair.fromBytes(fromB64(link.page_sk));

    it("derives keys and check code", () => {
      expect(deviceKey.publicKeyB64).toBe(link.device_pk);
      expect(pageKey.publicKeyB64).toBe(link.page_pk);
      expect(linkCheckCode(idBytes, deviceKey.publicKey)).toBe(link.check_code);
      const acctLink = AccountLink.fromParts(idBytes, deviceKey);
      expect(acctLink.id).toBe(link.id);
      expect(acctLink.checkCode).toBe(link.check_code);
    });

    it("opens join_box, attach_box and bundle_box and rejects wrong keys or aad", () => {
      const join = openLinkAnswer(deviceKey.toBytes(), idBytes, link.join_box);
      expect(join.kind).toBe("join");
      if (join.kind === "join") {
        expect(join.bundle).toEqual(JSON.parse(link.join_plain));
        // Roundtrip reseal/open with our TS implementation.
        const resealed = sealLinkAnswer(deviceKey.publicKey, idBytes, join.bundle);
        const reopened = openLinkAnswer(deviceKey.toBytes(), idBytes, resealed);
        expect(reopened).toEqual(join);
      }

      const attach = openLinkAnswer(deviceKey.toBytes(), idBytes, link.attach_box);
      expect(attach.kind).toBe("attach");
      if (attach.kind === "attach") {
        expect({ attach: attach.attach }).toEqual(JSON.parse(link.attach_plain));
      }

      if (link.admitted_box !== undefined && link.admitted_plain !== undefined) {
        const admitted = openLinkAnswer(deviceKey.toBytes(), idBytes, link.admitted_box);
        expect(admitted.kind).toBe("admitted");
        if (admitted.kind === "admitted") {
          expect({ admitted: admitted.admitted }).toEqual(JSON.parse(link.admitted_plain));
          const resealedAdmitted = sealLinkAnswer(deviceKey.publicKey, idBytes, { admitted: admitted.admitted });
          expect(openLinkAnswer(deviceKey.toBytes(), idBytes, resealedAdmitted)).toEqual(admitted);
        }
      }

      const bundle = openLinkBundle(pageKey.toBytes(), idBytes, link.bundle_box);
      expect(bundle).toEqual(JSON.parse(link.bundle_plain));
      const resealedBundle = sealLinkBundle(pageKey.publicKey, idBytes, bundle);
      expect(openLinkBundle(pageKey.toBytes(), idBytes, resealedBundle)).toEqual(bundle);

      // Wrong key or wrong link id must fail decryption.
      const wrongKey = EncKeyPair.generate();
      const wrongId = new Uint8Array(16).fill(0xff);
      expect(() => openLinkAnswer(wrongKey.toBytes(), idBytes, link.join_box)).toThrowError("could not decrypt");
      expect(() => openLinkAnswer(deviceKey.toBytes(), wrongId, link.join_box)).toThrowError("could not decrypt");
      expect(() => openLinkBundle(wrongKey.toBytes(), idBytes, link.bundle_box)).toThrowError("could not decrypt");
      expect(() => openLinkBundle(pageKey.toBytes(), wrongId, link.bundle_box)).toThrowError("could not decrypt");
    });
  });
});

describe("every vector file", () => {
  it("has signatures that verify from their own public fields", () => {
    let count = 0;
    const walk = (value: unknown): void => {
      if (Array.isArray(value)) return value.forEach(walk);
      if (typeof value !== "object" || value === null) return;
      const map = value as Record<string, unknown>;
      if (typeof map.signing_input === "string") {
        expect(
          verifySignatureB64(fromB64(map.signer_key as string), utf8(map.signing_input), map.sig as string),
        ).toBe(true);
        count += 1;
      }
      if (typeof map.person_signing_input === "string") {
        expect(
          verifySignatureB64(fromB64(map.person_key as string), utf8(map.person_signing_input), map.person_sig as string),
        ).toBe(true);
        count += 1;
      }
      Object.values(map).forEach(walk);
    };
    walk(ALL_VECTORS);
    // Two events, nineteen grants, four revocations, nine malformed grants,
    // six version 1 account grants, two header requests, two WebSocket
    // requests, one stream key record and five person signatures: the
    // count the Rust generator asserts.
    expect(count).toBe(50);
  });
});
