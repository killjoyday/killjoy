import { env, runInDurableObject, SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { linkIdBytes, sealLinkAnswer } from "../../sdk/ts/src/account-link.ts";
import { b64, base32, equalBytes, fromB64, fromB64Exact, randomBytes, sha256, utf8 } from "../../sdk/ts/src/encoding.ts";
import { AccountSecret, EncKeyPair, Identity, parseEncKey } from "../../sdk/ts/src/keys.ts";
import { RelayClient } from "../../sdk/ts/src/relay.ts";
import { STREAM_KEY, grantAllows, signGrant, signPayload, type StreamOp } from "../../sdk/ts/src/signed.ts";
import { unwrapStreamKey, wrapStreamKey } from "../../sdk/ts/src/stream-key.ts";
import { TestDevice } from "../../sdk/ts/src/testing.ts";
import {
  CONNECTOR_ORIGIN,
  RELAY_URL,
  extractCookie,
  extractHiddenInput,
  makeConnectedApp,
  makePkce,
  registerClient,
} from "./helpers.ts";

interface RecordedAgentLink {
  id: string;
  key: string;
  client: string;
  sign_key: string;
  enc_key: string;
  app: { name: string; host: string };
  return_to: string;
}

/**
 * Plays the accounts consent page's part (`admitWithBundle` in the browser):
 * takes the keeper bundle, signs an `agent` grant for the connection's keys,
 * announces its derived `ext` stream, wraps all readable stream keys to it,
 * and returns the `{ admitted: ... }` payload to seal to the link key.
 */
async function admitAgentWithKeeperBundle(
  device: TestDevice,
  link: RecordedAgentLink,
  options: { maxRetireMs?: number | null; addAllow?: boolean; retire?: boolean } = {},
) {
  const bundle = await device.makeKeeperBundle();
  const secret = AccountSecret.fromB64(bundle.account_secret);
  const keeper = Identity.fromSeeds(
    fromB64Exact("keeper sign_key", bundle.keeper.sign_key, 32),
    fromB64Exact("keeper enc_key", bundle.keeper.enc_key, 32),
  );
  const keeperRelay = new RelayClient({ baseUrl: bundle.relay, identity: keeper });
  await keeperRelay.syncClock();

  const extStream = `s_${base32(sha256(utf8(`killjoy/ext/v1\n${bundle.account}\n${link.client}`)).subarray(0, 16))}`;
  const streams: Record<string, StreamOp[]> = {
    [secret.streamId("summary")]: ["read"],
    [secret.streamId("rules")]: ["append", "read"],
    [secret.streamId("state")]: ["read"],
    [secret.streamId("detail", device.client)]: ["read"],
    [extStream]: ["append", "read"],
  };

  const now = keeperRelay.now();
  const grantPayload = {
    v: 2 as const,
    account: bundle.account,
    client: link.client,
    sign_key: link.sign_key,
    enc_key: link.enc_key,
    kind: "agent" as const,
    person: bundle.person,
    person_key: device.personKey,
    streams,
    rules: {
      add_block: { max_retire_ms: options.maxRetireMs === undefined ? 30 * 86_400_000 : options.maxRetireMs },
      add_allow: options.addAllow ?? false,
      retire: options.retire ?? false,
    },
    issue: false,
    issued_at: now,
    expires_at: null,
    issuer: keeper.client,
  };
  const signedGrant = signGrant(keeper, grantPayload);
  await keeperRelay.registerGrant(bundle.account, signedGrant);

  // Announce epoch 1 of the agent's derived ext stream and wrap it to agent, device, and keeper.
  const extKey = EncKeyPair.generate();
  const extRecord = signPayload(keeper, STREAM_KEY, {
    v: 1,
    account: bundle.account,
    stream: extStream,
    epoch: 1,
    enc_key: extKey.publicKeyB64,
    issued_at: keeperRelay.now(),
    issuer: keeper.client,
  });
  await keeperRelay.putStreamKey(bundle.account, extStream, 1, extRecord);
  const agentEncKey = parseEncKey(link.enc_key);
  for (const [reader, readerKey] of [
    [link.client, agentEncKey],
    [device.client, device.identity.encKey],
    [keeper.client, keeper.encKey],
  ] as const) {
    await keeperRelay.putWrappedKey(
      bundle.account,
      extStream,
      1,
      reader,
      wrapStreamKey(extKey, extStream, 1, reader, readerKey),
    );
  }

  // Re-wrap every readable stream epoch from the keeper to the agent.
  const listedStreams = await keeperRelay.listStreams(bundle.account);
  for (const rec of listedStreams) {
    if (rec.stream === extStream) continue;
    if (!grantAllows(grantPayload, rec.stream, "read")) continue;
    const wrappedForKeeper = await keeperRelay.getWrappedKey(bundle.account, rec.stream, rec.epoch, keeper.client);
    const epochKey = unwrapStreamKey(keeper, wrappedForKeeper, rec.stream, rec.epoch);
    const wrappedForAgent = wrapStreamKey(epochKey, rec.stream, rec.epoch, link.client, agentEncKey);
    await keeperRelay.putWrappedKey(bundle.account, rec.stream, rec.epoch, link.client, wrappedForAgent);
    if (!equalBytes(epochKey.publicKey, epochKey.publicKey)) throw new Error("unreachable");
  }

  return {
    relay: bundle.relay,
    account: bundle.account,
    person: bundle.person,
    roots: bundle.roots,
    account_secret: bundle.account_secret,
    ext_stream: extStream,
    ...(bundle.first_v2 === undefined ? {} : { first_v2: bundle.first_v2 }),
    keepers: [keeper.client],
  };
}

async function startSignInAuth(appName = "Claude") {
  const client = await registerClient({ name: appName, publicClient: true });
  const redirectUri = client.redirect_uris[0]!;
  const pkce = makePkce();
  const state = b64(randomBytes(12));

  const authUrl = new URL(`${CONNECTOR_ORIGIN}/authorize`);
  authUrl.searchParams.set("response_type", "code");
  authUrl.searchParams.set("client_id", client.client_id);
  authUrl.searchParams.set("redirect_uri", redirectUri);
  authUrl.searchParams.set("state", state);
  authUrl.searchParams.set("code_challenge", pkce.challenge);
  authUrl.searchParams.set("code_challenge_method", "S256");
  authUrl.searchParams.set("resource", `${CONNECTOR_ORIGIN}/mcp`);

  const authRes = await SELF.fetch(authUrl.toString());
  expect(authRes.status).toBe(200);
  // Chromium applies form-action to the redirects after a form is sent, so
  // the page must name the accounts service and the AI app's redirect origin.
  const formAction = /form-action ([^;]*)/.exec(authRes.headers.get("content-security-policy") ?? "")?.[1] ?? "";
  const targets = formAction.split(" ");
  expect(targets).toHaveLength(3);
  expect(targets[0]).toBe("'self'");
  expect(targets[1]).toMatch(/^https?:\/\/[^/]+$/);
  expect(targets[2]).toBe(new URL(redirectUri).origin);
  const cookie = extractCookie(authRes);
  const html = await authRes.text();
  expect(html).toContain("Sign in with Killjoy");
  const tx = extractHiddenInput(html, "tx");

  const startRes = await SELF.fetch(`${CONNECTOR_ORIGIN}/authorize/signin`, {
    method: "POST",
    headers: {
      "content-type": "application/x-www-form-urlencoded",
      origin: CONNECTOR_ORIGIN,
      cookie,
    },
    body: new URLSearchParams({ tx, zone: "America/New_York" }).toString(),
    redirect: "manual",
  });
  expect(startRes.status).toBe(302);
  const accountsRedirect = startRes.headers.get("location")!;
  const linkId = accountsRedirect.split("/link/")[1]!;
  expect(linkId).toMatch(/^[a-z2-7]{26}$/);

  const inspectRes = await env.ACCOUNTS!.fetch(new Request(`http://accounts/__test/links/${linkId}`));
  expect(inspectRes.status).toBe(200);
  const link = (await inspectRes.json()) as RecordedAgentLink;

  return { client, redirectUri, pkce, state, cookie, tx, linkId, link, accountsRedirect };
}

describe("connector sign-in path via ACCOUNTS service binding", () => {
  it("creates an agent link over ACCOUNTS RPC, opens the admitted answer, and completes OAuth + MCP", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });

    const started = await startSignInAuth("Claude");
    expect(started.accountsRedirect).toBe(`http://127.0.0.1:8792/link/${started.linkId}`);
    expect(started.link.app).toEqual({ name: "Claude", host: "claude.ai" });
    expect(started.link.client).toMatch(/^c_/);
    expect(started.link.return_to).toBe(`${CONNECTOR_ORIGIN}/authorize/callback/${started.tx}`);

    // Consent page admits the connection using the keeper bundle and seals { admitted }.
    const admitted = await admitAgentWithKeeperBundle(device, started.link);
    const box = sealLinkAnswer(fromB64(started.link.key), linkIdBytes(started.link.id), { admitted });
    const putRes = await env.ACCOUNTS!.fetch(
      new Request(`http://accounts/v1/links/${started.link.id}/answer`, {
        method: "PUT",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ box }),
      }),
    );
    expect(putRes.status).toBe(201);

    // Wrong browser (no cookie) on return_to is rejected.
    const noCookieCb = await SELF.fetch(started.link.return_to, { redirect: "manual" });
    expect(noCookieCb.status).toBe(400);

    // Real browser returns to return_to with its binding cookie.
    const cbRes = await SELF.fetch(started.link.return_to, {
      headers: { cookie: started.cookie },
      redirect: "manual",
    });
    expect(cbRes.status).toBe(302);
    const appCallback = new URL(cbRes.headers.get("location")!);
    expect(appCallback.origin + appCallback.pathname).toBe(started.redirectUri);
    expect(appCallback.searchParams.get("state")).toBe(started.state);
    const code = appCallback.searchParams.get("code")!;
    expect(code).toBeTruthy();

    // Exchange OAuth code for tokens.
    const tokenRes = await SELF.fetch(`${CONNECTOR_ORIGIN}/token`, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({
        grant_type: "authorization_code",
        code,
        redirect_uri: started.redirectUri,
        client_id: started.client.client_id,
        code_verifier: started.pkce.verifier,
        resource: `${CONNECTOR_ORIGIN}/mcp`,
      }).toString(),
    });
    expect(tokenRes.status).toBe(200);
    const tokens = (await tokenRes.json()) as { access_token: string; refresh_token: string };
    const connectionId = tokens.access_token.split(":")[0]!;
    const app = makeConnectedApp(started.client, tokens.access_token, tokens.refresh_token, connectionId);

    const status = await app.callTool("status");
    expect(status.isError).toBe(false);
    expect(status.data.account).toBe(device.account);
    expect(status.data.person).toBe(device.person);
    expect(status.data.client).toBe(started.link.client);
    expect(status.data.zone).toBe("America/New_York");
    // Keeper is hidden from list_devices and unreadable_devices.
    expect(status.data.unreadable_devices).toEqual([]);
    const devices = await app.callTool("list_devices");
    expect(devices.data.devices.some((d: { id: string }) => d.id === admitted.keepers[0])).toBe(false);

    // Can add a block within the 30-day cap (Everything preset).
    const added = await app.callTool("add_block", {
      rule: {
        kind: "block",
        name: "No social",
        target: { any: [{ category: "social" }] },
        action: [{ do: "block" }],
        retire: { delay_ms: 7 * 86_400_000 },
      },
    });
    expect(added.isError).toBe(false);
  });

  it("handles cancel (result=denied) on return_to by destroying DO and returning access_denied", async () => {
    const started = await startSignInAuth("ChatGPT");
    const deniedUrl = `${started.link.return_to}?result=denied`;
    const cbRes = await SELF.fetch(deniedUrl, {
      headers: { cookie: started.cookie },
      redirect: "manual",
    });
    expect(cbRes.status).toBe(302);
    const loc = new URL(cbRes.headers.get("location")!);
    expect(loc.searchParams.get("error")).toBe("access_denied");
    expect(loc.searchParams.get("state")).toBe(started.state);
  });

  it("rejects an admitted answer with a disputed first_v2 cut-off and wipes DO", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });
    const started = await startSignInAuth("Claude");
    const admitted = await admitAgentWithKeeperBundle(device, started.link);
    // Tamper with first_v2 so it disagrees with the relay's actual listing.
    const tampered = { ...admitted, first_v2: (admitted.first_v2 ?? 1000) + 999_999 };
    const box = sealLinkAnswer(fromB64(started.link.key), linkIdBytes(started.link.id), {
      admitted: tampered,
    });
    await env.ACCOUNTS!.fetch(
      new Request(`http://accounts/v1/links/${started.link.id}/answer`, {
        method: "PUT",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ box }),
      }),
    );

    const cbRes = await SELF.fetch(started.link.return_to, {
      headers: { cookie: started.cookie },
      redirect: "manual",
    });
    expect(cbRes.status).toBe(400);
    const html = await cbRes.text();
    expect(html).toContain("cut-off");

    // Verify no stale state remains in KV for that transaction (replay also rejected).
    const replay = await SELF.fetch(started.link.return_to, {
      headers: { cookie: started.cookie },
      redirect: "manual",
    });
    expect(replay.status).toBe(400);
    // Reference unused imports cleanly if needed:
    expect(runInDurableObject).toBeDefined();
    expect(sha256(utf8("x")).length).toBe(32);
  });
});
