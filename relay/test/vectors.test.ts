// Checks the relay's signature verification against the test vectors shared
// with the Rust implementation in testdata/vectors/. Skips when there are none.
//
// Each *.json file holds `{ "cases": [...] }` (or a bare array of cases). A case:
//
//   name         string, for messages
//   kind         "request" | "event" | "grant" | "revocation" | "streamkey" | "client_id"
//   public_key   base64url Ed25519 public key of the signer
//   valid        boolean, default true; false means verification must fail
//   signing_input  optional: the exact string signed, compared with the relay's
//
//   request:     method, path_and_query, time (ms, number or string),
//                body (base64url of the raw body bytes), sig
//   event:       envelope (the JSON envelope, including sig)
//   grant, revocation, streamkey:  value ("payload_b64.sig_b64")
//   client_id:   client (the id derived from public_key)
//
// Cases of any other kind are ignored, so the files may carry vectors only
// Rust uses (sealing, stream ids, ...).

import { describe, expect, it } from "vitest";
import { b64decode, b64encode, sha256 } from "../src/encoding";
import {
  clientIdFor,
  eventSigningInput,
  parseEnvelope,
  parseGrant,
  parseRevocation,
  parseStreamKey,
  requestSigningInput,
  verifyEd25519,
  verifyEvent,
} from "../src/protocol";

type Case = Record<string, any> & { name?: string; kind: string; public_key: string; valid?: boolean };

const files = import.meta.glob<unknown>("../../testdata/vectors/*.json", { eager: true, import: "default" });
const cases: Array<[string, Case]> = Object.entries(files).flatMap(([file, content]) => {
  const list = Array.isArray(content) ? content : (content as { cases?: Case[] }).cases ?? [];
  return list.map((c: Case, i: number) => [`${file.split("/").pop()} ${c.name ?? `#${i}`} (${c.kind})`, c] as [string, Case]);
});

/** Returns whether the case verifies, checking signing_input along the way. */
async function verify(c: Case): Promise<boolean> {
  try {
    switch (c.kind) {
      case "request": {
        const body = b64decode(c.body ?? "") ?? new Uint8Array();
        const input = requestSigningInput(c.method, c.path_and_query, String(c.time), b64encode(await sha256(body)));
        if (c.signing_input !== undefined) expect(input).toBe(c.signing_input);
        const sig = b64decode(c.sig);
        return sig !== null && (await verifyEd25519(b64decode(c.public_key)!, sig, input));
      }
      case "event": {
        const envelope = parseEnvelope(c.envelope);
        if (c.signing_input !== undefined) {
          const hash = b64encode(await sha256(b64decode(envelope.body)!));
          expect(eventSigningInput(envelope, hash)).toBe(c.signing_input);
        }
        return await verifyEvent(envelope, c.public_key);
      }
      case "grant":
        return await (await parseGrant(c.value)).verify(c.public_key);
      case "revocation":
        return await parseRevocation(c.value).verify(c.public_key);
      case "streamkey":
        return await parseStreamKey(c.value).verify(c.public_key);
      case "client_id":
        return (await clientIdFor(b64decode(c.public_key)!)) === c.client;
    }
  } catch (err) {
    // A malformed value counts as failing verification, unless the case
    // expects it to verify.
    if (c.valid === false) return false;
    throw err;
  }
  throw new Error(`unreachable: ${c.kind}`);
}

const KINDS = new Set(["request", "event", "grant", "revocation", "streamkey", "client_id"]);
const relevant = cases.filter(([, c]) => KINDS.has(c.kind));

describe.skipIf(relevant.length === 0)("shared test vectors", () => {
  it.each(relevant)("%s", async (_, c) => {
    expect(await verify(c)).toBe(c.valid !== false);
  });
});
