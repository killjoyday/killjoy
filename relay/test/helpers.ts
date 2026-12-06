import { exports } from "cloudflare:workers";
import { expect } from "vitest";
import { type Fetch, type GrantFields, Identity, RelayClient, createTestAccount, randomId, signGrant, signStreamKey } from "./client";

export const BASE = "https://relay.test";
export const SIGNUP_TOKEN = "test-signup-token";

export const fetchRelay: Fetch = (request) => exports.default.fetch(request);

export type TestAccount = Awaited<ReturnType<typeof newAccount>>;

export async function newAccount() {
  const t = await createTestAccount(BASE, fetchRelay, SIGNUP_TOKEN);
  expect(t.created.status).toBe(201);
  return t;
}

/**
 * A new client with a grant from `issuer`, registered by `registrar`
 * (the issuer's own client by default).
 */
export async function addClient(
  t: { account: string; who: { person: string; person_key: string | null } },
  issuer: { identity: Identity; client: RelayClient },
  fields: Partial<GrantFields>,
  expectStatus = 201,
) {
  const identity = await Identity.generate();
  const grant = await signGrant(issuer.identity, identity, {
    account: t.account,
    ...t.who,
    kind: "app",
    // A grant that may issue has to cover every stream.
    streams: fields.issue ? { "*": ["append", "read"] } : {},
    ...fields,
  });
  const reply = await issuer.client.registerGrant(t.account, grant);
  expect(reply.status, JSON.stringify(reply.body)).toBe(expectStatus);
  return { identity, client: new RelayClient(BASE, identity, fetchRelay), grant };
}

export function rootOf(t: TestAccount) {
  return { identity: t.root, client: t.client };
}

/** A new stream with epoch 1 announced by the root. */
export async function newStream(t: TestAccount, epoch = 1): Promise<string> {
  const stream = randomId("s_");
  const reply = await t.client.announceKey(t.account, stream, epoch, await signStreamKey(t.root, t.account, stream, epoch));
  expect(reply.status).toBe(201);
  return stream;
}

export const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
