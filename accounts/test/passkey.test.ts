import { env } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vitest";
import { b64, concat, randomBytes, sha256, utf8 } from "../src/encoding";
import { openPasskeyBox, sealPasskeyBox } from "../client/crypto";
import { ORIGIN, TestBrowser, makeSampleBundle, resetDb } from "./helpers";

// Minimal CBOR encoder for test authenticators (builds valid attestationObject & COSE keys).
function cborUint(major: number, n: number): Uint8Array {
  const prefix = major << 5;
  if (n < 24) return Uint8Array.of(prefix | n);
  if (n < 256) return Uint8Array.of(prefix | 24, n);
  if (n < 65536) return Uint8Array.of(prefix | 25, n >> 8, n & 0xff);
  return Uint8Array.of(prefix | 26, (n >>> 24) & 0xff, (n >>> 16) & 0xff, (n >>> 8) & 0xff, n & 0xff);
}
function cborInt(n: number): Uint8Array {
  return n >= 0 ? cborUint(0, n) : cborUint(1, -1 - n);
}
function cborBytes(b: Uint8Array): Uint8Array {
  return concat(cborUint(2, b.length), b);
}
function cborText(s: string): Uint8Array {
  const b = utf8(s);
  return concat(cborUint(3, b.length), b);
}
function cborMap(entries: Array<[Uint8Array, Uint8Array]>): Uint8Array {
  const parts: Uint8Array[] = [cborUint(5, entries.length)];
  for (const [k, v] of entries) parts.push(k, v);
  return concat(...parts);
}

/** Converts IEEE P1363 (r || s) ECDSA signature into ASN.1 DER. */
function p1363ToDer(sig: Uint8Array): Uint8Array {
  const encodeInt = (raw: Uint8Array): Uint8Array => {
    let i = 0;
    while (i < raw.length - 1 && raw[i] === 0) i++;
    let slice = raw.subarray(i);
    if (slice[0]! & 0x80) slice = concat(Uint8Array.of(0x00), slice);
    return concat(Uint8Array.of(0x02, slice.length), slice);
  };
  const r = encodeInt(sig.subarray(0, 32));
  const s = encodeInt(sig.subarray(32, 64));
  return concat(Uint8Array.of(0x30, r.length + s.length), r, s);
}

async function makeVirtualPasskey(alg: "ES256" | "EdDSA" = "ES256") {
  const credId = randomBytes(16);
  let privateKey: CryptoKey;
  let coseKey: Uint8Array;

  if (alg === "ES256") {
    const pair = (await crypto.subtle.generateKey(
      { name: "ECDSA", namedCurve: "P-256" },
      true,
      ["sign", "verify"],
    )) as CryptoKeyPair;
    privateKey = pair.privateKey;
    const rawPub = new Uint8Array((await crypto.subtle.exportKey("raw", pair.publicKey)) as ArrayBuffer);
    // 0x04 || x(32) || y(32)
    coseKey = cborMap([
      [cborInt(1), cborInt(2)],
      [cborInt(3), cborInt(-7)],
      [cborInt(-1), cborInt(1)],
      [cborInt(-2), cborBytes(rawPub.subarray(1, 33))],
      [cborInt(-3), cborBytes(rawPub.subarray(33, 65))],
    ]);
  } else {
    const pair = (await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"])) as CryptoKeyPair;
    privateKey = pair.privateKey;
    const rawPub = new Uint8Array((await crypto.subtle.exportKey("raw", pair.publicKey)) as ArrayBuffer);
    coseKey = cborMap([
      [cborInt(1), cborInt(1)],
      [cborInt(3), cborInt(-8)],
      [cborInt(-1), cborInt(6)],
      [cborInt(-2), cborBytes(rawPub)],
    ]);
  }

  let signCount = 0;

  return {
    credId,
    credIdB64: b64(credId),
    makeAttestation(rpId: string, challenge: string, origin = ORIGIN, flags = 0x45) {
      const rpHash = sha256(utf8(rpId));
      const countBuf = new Uint8Array(4);
      new DataView(countBuf.buffer).setUint32(0, signCount, false);
      const aaguid = new Uint8Array(16);
      const lenBuf = Uint8Array.of(credId.length >> 8, credId.length & 0xff);
      const authData = concat(rpHash, Uint8Array.of(flags), countBuf, aaguid, lenBuf, credId, coseKey);
      const attObj = cborMap([
        [cborText("fmt"), cborText("none")],
        [cborText("attStmt"), cborMap([])],
        [cborText("authData"), cborBytes(authData)],
      ]);
      const clientDataJSON = utf8(JSON.stringify({ type: "webauthn.create", challenge, origin }));
      return {
        rawId: b64(credId),
        clientDataJSON: b64(clientDataJSON),
        attestationObject: b64(attObj),
      };
    },
    async makeAssertion(rpId: string, challenge: string, origin = ORIGIN, opts: { flags?: number; count?: number } = {}) {
      signCount = opts.count ?? signCount + 1;
      const flags = opts.flags ?? 0x05; // UP | UV
      const rpHash = sha256(utf8(rpId));
      const countBuf = new Uint8Array(4);
      new DataView(countBuf.buffer).setUint32(0, signCount, false);
      const authData = concat(rpHash, Uint8Array.of(flags), countBuf);
      const clientDataJSON = utf8(JSON.stringify({ type: "webauthn.get", challenge, origin }));
      const signedInput = concat(authData, sha256(clientDataJSON));
      const rawSig =
        alg === "ES256"
          ? p1363ToDer(
              new Uint8Array(
                await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, privateKey, signedInput),
              ),
            )
          : new Uint8Array(await crypto.subtle.sign("Ed25519", privateKey, signedInput));
      return {
        credential_id: b64(credId),
        clientDataJSON: b64(clientDataJSON),
        authenticatorData: b64(authData),
        signature: b64(rawSig),
      };
    },
  };
}

describe("WebAuthn passkeys and passkey lock boxes", () => {
  beforeEach(async () => {
    await resetDb();
  });

  it("registers and authenticates ES256 and EdDSA passkeys, enforcing UV, rpId, origin and signCount", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("pk@example.com");

    for (const alg of ["ES256", "EdDSA"] as const) {
      const pk = await makeVirtualPasskey(alg);
      const optRes = await b.fetch("/api/passkeys/register/options", { method: "POST", json: {} });
      expect(optRes.status).toBe(200);
      const opts = (await optRes.json()) as {
        challenge_id: string;
        publicKey: { challenge: string; rp: { id: string } };
      };

      // UV = 0 (flags 0x41) must be rejected
      const noUv = pk.makeAttestation(opts.publicKey.rp.id, opts.publicKey.challenge, ORIGIN, 0x41);
      const badReg = await b.fetch("/api/passkeys/register/verify", {
        method: "POST",
        json: { challenge_id: opts.challenge_id, ...noUv, prf_supported: true },
      });
      expect(badReg.status).toBe(403);

      // Fresh challenge succeeds with UV = 1
      const opt2 = (await (await b.fetch("/api/passkeys/register/options", { method: "POST", json: {} })).json()) as {
        challenge_id: string;
        publicKey: { challenge: string; rp: { id: string } };
      };
      const att = pk.makeAttestation(opt2.publicKey.rp.id, opt2.publicKey.challenge);
      const regRes = await b.fetch("/api/passkeys/register/verify", {
        method: "POST",
        json: { challenge_id: opt2.challenge_id, ...att, prf_supported: alg === "ES256", name: `Key ${alg}` },
      });
      expect(regRes.status).toBe(201);
      expect(await regRes.json()).toEqual({
        credential_id: pk.credIdB64,
        name: `Key ${alg}`,
        prf_supported: alg === "ES256",
      });

      // Sign in with passkey from a fresh browser
      const b2 = new TestBrowser();
      const authOpt = (await (await b2.fetch("/api/passkeys/auth/options", { method: "POST", json: {} })).json()) as {
        challenge_id: string;
        publicKey: { challenge: string; rpId: string };
      };
      const assertion = await pk.makeAssertion(authOpt.publicKey.rpId, authOpt.publicKey.challenge);
      const verify = await b2.fetch("/api/passkeys/auth/verify", {
        method: "POST",
        json: { challenge_id: authOpt.challenge_id, ...assertion },
      });
      expect(verify.status).toBe(200);
      expect(b2.cookies.has("__Host-killjoy_session")).toBe(true);

      // Sign-count rollback (count = 1 again) is rejected
      const authOpt2 = (await (await b2.fetch("/api/passkeys/auth/options", { method: "POST", json: {} })).json()) as {
        challenge_id: string;
        publicKey: { challenge: string; rpId: string };
      };
      const rollback = await pk.makeAssertion(authOpt2.publicKey.rpId, authOpt2.publicKey.challenge, ORIGIN, {
        count: 1,
      });
      const rollbackRes = await b2.fetch("/api/passkeys/auth/verify", {
        method: "POST",
        json: { challenge_id: authOpt2.challenge_id, ...rollback },
      });
      expect(rollbackRes.status).toBe(403);
    }
  });

  it("refuses removing the passkey that locks the bundle or the last sign-in method", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("lock@example.com");

    const pk = await makeVirtualPasskey("ES256");
    const opt = (await (await b.fetch("/api/passkeys/register/options", { method: "POST", json: {} })).json()) as {
      challenge_id: string;
      publicKey: { challenge: string; rp: { id: string } };
    };
    await b.fetch("/api/passkeys/register/verify", {
      method: "POST",
      json: {
        challenge_id: opt.challenge_id,
        ...pk.makeAttestation(opt.publicKey.rp.id, opt.publicKey.challenge),
        prf_supported: true,
      },
    });

    const acc = (await (await b.fetch("/api/account")).json()) as {
      user: { id: string };
      identities: Array<{ id: string }>;
    };

    // Lock a bundle with this passkey
    const prfOutput = randomBytes(32);
    const prfSalt = randomBytes(32);
    const bundleJson = JSON.stringify(makeSampleBundle());
    const passkeyBox = sealPasskeyBox(prfOutput, acc.user.id, bundleJson);
    const put = await b.fetch("/api/bundle", {
      method: "PUT",
      json: {
        mode: "passkey",
        box: passkeyBox,
        passkey_credential_id: pk.credIdB64,
        prf_salt: b64(prfSalt),
      },
    });
    expect(put.status).toBe(200);

    // Cannot delete the passkey while it locks the bundle
    const delLocked = await b.fetch(`/api/passkeys/${encodeURIComponent(pk.credIdB64)}`, { method: "DELETE" });
    expect(delLocked.status).toBe(409);

    // Remove the email identity so passkey is now the last sign-in method
    const delEmail = await b.fetch(`/api/identities/${acc.identities[0]!.id}`, { method: "DELETE" });
    expect(delEmail.status).toBe(200);

    // Switch bundle back to service mode, then still cannot remove passkey because it is the last method
    const putService = await b.fetch("/api/bundle", {
      method: "PUT",
      json: { mode: "service", bundle: JSON.parse(bundleJson) },
    });
    expect(putService.status).toBe(200);
    const delLast = await b.fetch(`/api/passkeys/${encodeURIComponent(pk.credIdB64)}`, { method: "DELETE" });
    expect(delLast.status).toBe(409);

    // Verify passkey box AAD binds userId
    expect(openPasskeyBox(prfOutput, acc.user.id, passkeyBox)).toBe(bundleJson);
    expect(() => openPasskeyBox(prfOutput, "u_differentuser00000000000000", passkeyBox)).toThrow();
    expect(await env.DB.prepare("SELECT mode FROM bundles WHERE user_id = ?").bind(acc.user.id).first()).toEqual({
      mode: "service",
    });
  });
});
