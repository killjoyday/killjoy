// Generates testdata/vectors/account_link.ts.json deterministically using
// sdk/ts HPKE/encoding/keys and killjoy-accounts's check code and ticket signing.

import { writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { ed25519 } from "@noble/curves/ed25519.js";
import { b64, base32, sha256, utf8 } from "../../sdk/ts/src/encoding.ts";
import { hpkeSeal } from "../../sdk/ts/src/hpke.ts";
import { extStreamFor } from "../../sdk/ts/src/ids.ts";
import { EncKeyPair, Identity } from "../../sdk/ts/src/keys.ts";
import { computeCheckCode, ed25519PublicKeyFromSeed, signSignupTicket } from "../src/crypto.ts";

function seed(label: string): Uint8Array {
  return sha256(utf8(`killjoy test vector: ${label}`));
}

const idBytes = seed("account link id").subarray(0, 16);
const linkId = base32(idBytes);

const deviceKey = EncKeyPair.fromBytes(seed("account link device key"));
const pageKey = EncKeyPair.fromBytes(seed("account link page key"));
const checkCode = computeCheckCode(idBytes, deviceKey.publicKey);

// Deterministic ticket signing key & ticket
const ticketSeed = seed("account signup ticket key");
const ticketSeedB64 = b64(ticketSeed);
const ticketPubB64 = await ed25519PublicKeyFromSeed(ticketSeedB64);

const userId = "u_" + base32(seed("account sign-in id").subarray(0, 16));
const jti = base32(seed("account signup ticket jti").subarray(0, 16));
const { payloadText: ticketPayload, ticket } = await signSignupTicket(ticketSeedB64, {
  v: 1,
  sub: userId,
  relay: "https://relay.killjoy.day",
  exp: 1796500600000,
  jti,
});

// Build a completely protocol-valid v1 bundle with a real v2 keeper grant
const accountId = "a_" + base32(seed("account link account").subarray(0, 16));
const accountSecret = seed("account link secret");
const personSeed = seed("account link person");
const personPub = ed25519.getPublicKey(personSeed);
const personId = "p_" + base32(sha256(personPub).subarray(0, 16));

const rootId = Identity.fromSeeds(seed("account link root sign"), seed("account link root enc"));
const keeperSignSeed = seed("account link keeper sign");
const keeperEnc = EncKeyPair.fromBytes(seed("account link keeper enc"));
const keeperId = Identity.fromSeeds(keeperSignSeed, keeperEnc.toBytes());

const grantPayload = {
  v: 2,
  account: accountId,
  client: keeperId.client,
  sign_key: keeperId.signKeyB64,
  enc_key: keeperId.encKeyB64,
  kind: "device",
  person: personId,
  person_key: b64(personPub),
  streams: { "*": ["append", "read"] },
  rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
  issue: true,
  issued_at: 1796500000000,
  expires_at: null,
  issuer: rootId.client,
};
const grantPayloadB64 = b64(utf8(JSON.stringify(grantPayload)));
const grantSig = rootId.signB64(`killjoy/grant/v2\n${grantPayloadB64}`);
const keeperGrant = `${grantPayloadB64}.${grantSig}`;

const bundle = {
  v: 1,
  relay: "https://relay.killjoy.day",
  account: accountId,
  roots: [rootId.signKeyB64],
  account_secret: b64(accountSecret),
  person: personId,
  first_v2: 1796500000000,
  keeper: {
    client: keeperId.client,
    sign_key: b64(keeperSignSeed),
    enc_key: b64(keeperEnc.toBytes()),
    grant: keeperGrant,
  },
};

const joinPlain = JSON.stringify(bundle);
const joinBox = b64(
  hpkeSeal(
    deviceKey.publicKey,
    "killjoy/account/link/v1",
    idBytes,
    utf8(joinPlain),
    seed("account link join ikm_e"),
  ),
);

const attachPlain = JSON.stringify({
  attach: {
    key: pageKey.publicKeyB64,
    signup_ticket: ticket,
  },
});
const attachBox = b64(
  hpkeSeal(
    deviceKey.publicKey,
    "killjoy/account/link/v1",
    idBytes,
    utf8(attachPlain),
    seed("account link attach ikm_e"),
  ),
);

const bundlePlain = JSON.stringify(bundle);
const bundleBox = b64(
  hpkeSeal(
    pageKey.publicKey,
    "killjoy/account/bundle/v1",
    idBytes,
    utf8(bundlePlain),
    seed("account link bundle ikm_e"),
  ),
);

const agentId = Identity.fromSeeds(seed("account link agent sign"), seed("account link agent enc"));
const admittedPlain = JSON.stringify({
  admitted: {
    relay: "https://relay.killjoy.day",
    account: accountId,
    person: personId,
    roots: [rootId.signKeyB64],
    account_secret: b64(accountSecret),
    ext_stream: extStreamFor(accountId, agentId.client),
    first_v2: 1796500000000,
    keepers: [keeperId.client],
  },
});
const admittedBox = b64(
  hpkeSeal(
    deviceKey.publicKey,
    "killjoy/account/link/v1",
    idBytes,
    utf8(admittedPlain),
    seed("account link admitted ikm_e"),
  ),
);

const vector = {
  link: {
    id: linkId,
    device_sk: b64(deviceKey.toBytes()),
    device_pk: deviceKey.publicKeyB64,
    check_code: checkCode,
    join_plain: joinPlain,
    join_box: joinBox,
    attach_plain: attachPlain,
    attach_box: attachBox,
    admitted_plain: admittedPlain,
    admitted_box: admittedBox,
    page_sk: b64(pageKey.toBytes()),
    page_pk: pageKey.publicKeyB64,
    bundle_plain: bundlePlain,
    bundle_box: bundleBox,
  },
  ticket: {
    public_key: ticketPubB64,
    payload: ticketPayload,
    ticket,
  },
};

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const outPath = resolve(repoRoot, "testdata/vectors/account_link.ts.json");
writeFileSync(outPath, `${JSON.stringify(vector, null, 2)}\n`, "utf8");
console.log(`Wrote ${outPath}`);
