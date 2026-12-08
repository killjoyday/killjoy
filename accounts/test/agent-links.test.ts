import { env, exports } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vitest";
import { EncKeyPair, Identity } from "../../sdk/ts/src/keys.ts";
import { openLinkAnswer } from "../../sdk/ts/src/account-link.ts";
import { extStreamFor } from "../../sdk/ts/src/ids.ts";
import { base32, randomBytes } from "../src/encoding";
import { sealLinkAnswer } from "../client/crypto";
import { createAgentLink } from "../src/links";
import { purgeExpired } from "../src/purge";
import { TestBrowser, makeSampleBundle, resetDb } from "./helpers";

function makeAgentLinkInput(overrides: Partial<Parameters<typeof exports.default.createAgentLink>[0]> = {}) {
  const idBytes = randomBytes(16);
  const id = base32(idBytes);
  const linkKey = EncKeyPair.generate();
  const agent = Identity.generate();
  return {
    idBytes,
    linkKey,
    agent,
    input: {
      id,
      key: linkKey.publicKeyB64,
      client: agent.client,
      sign_key: agent.signKeyB64,
      enc_key: agent.encKeyB64,
      app: { name: "Claude", host: "claude.ai" },
      return_to: "https://mcp.killjoy.day/oauth/callback?state=abc123",
      ...overrides,
    },
  };
}

describe("agent links RPC, consent page, and Connections", () => {
  beforeEach(async () => {
    await resetDb();
  });

  it("refuses kind: 'agent' on the public POST /v1/links route", async () => {
    const b = new TestBrowser();
    const { input } = makeAgentLinkInput();
    const res = await b.fetch("/v1/links", {
      method: "POST",
      omitOrigin: true,
      json: {
        id: input.id,
        key: input.key,
        name: "Claude",
        kind: "agent",
        purpose: "join",
      },
    });
    expect(res.status).toBe(400);
    const body = (await res.json()) as { error: { code: string } };
    expect(body.error.code).toBe("bad_request");
  });

  it("validates createAgentLink inputs via WorkerEntrypoint RPC and enforces CONNECTOR_ORIGINS", async () => {
    const { input } = makeAgentLinkInput();
    const created = await exports.default.createAgentLink(input);
    expect(created.id).toBe(input.id);
    expect(created.expires_at).toBeGreaterThan(Date.now());

    // Idempotent retry succeeds with the same expiry.
    const retry = await exports.default.createAgentLink(input);
    expect(retry).toEqual(created);

    // Negative validation & conflict checks (tested directly against the RPC
    // implementation so workerd's RPC error bridge doesn't emit spurious
    // unhandled-rejection noise in vitest).
    const allowed = ["https://mcp.killjoy.day"];
    await expect(
      createAgentLink(env.DB, { ...input, app: { name: "Other", host: "other.example" } }, allowed),
    ).rejects.toThrow(/already in use/);

    // Refuses return_to outside CONNECTOR_ORIGINS.
    const badOrigin = makeAgentLinkInput({ return_to: "https://evil.example/cb" });
    await expect(createAgentLink(env.DB, badOrigin.input, allowed)).rejects.toThrow(/connector origin/);

    // Refuses return_to with credentials.
    const badCreds = makeAgentLinkInput({ return_to: "https://user:pass@mcp.killjoy.day/cb" });
    await expect(createAgentLink(env.DB, badCreds.input, allowed)).rejects.toThrow(/connector origin/);

    // Refuses mismatched client id and sign_key.
    const other = Identity.generate();
    const badClient = makeAgentLinkInput({ client: other.client });
    await expect(createAgentLink(env.DB, badClient.input, allowed)).rejects.toThrow(/derived from sign_key/);

    // Refuses empty app name or host with whitespace.
    await expect(
      createAgentLink(env.DB, makeAgentLinkInput({ app: { name: "   ", host: "claude.ai" } }).input, allowed),
    ).rejects.toThrow(/app\.name/);
    await expect(
      createAgentLink(env.DB, makeAgentLinkInput({ app: { name: "Claude", host: "bad host" } }).input, allowed),
    ).rejects.toThrow(/app\.host/);
  });

  it("renders the agent consent page with no check code, requires sign-in and account, and records Connections on answer", async () => {
    const { idBytes, linkKey, agent, input } = makeAgentLinkInput();
    await exports.default.createAgentLink(input);

    // 1. Unauthenticated browser is redirected to sign-in with ?next=/link/{id}.
    const anon = new TestBrowser();
    const redir = await anon.fetch(`/link/${input.id}`, { headers: { accept: "text/html" } });
    expect(redir.status).toBe(302);
    expect(redir.headers.get("location")).toBe(`/?next=${encodeURIComponent(`/link/${input.id}`)}`);

    // 2. Signed-in user with NO Killjoy account is told to set up Killjoy on a device first.
    const b = new TestBrowser();
    await b.signInWithEmail("agent-user@example.com");
    const noAcctRes = await b.fetch(`/link/${input.id}`, { headers: { accept: "text/html" } });
    expect(noAcctRes.status).toBe(200);
    const noAcctHtml = await noAcctRes.text();
    expect(noAcctHtml).toContain("Connect Claude");
    expect(noAcctHtml).toContain("claude.ai");
    expect(noAcctHtml).toContain("Set up Killjoy on a phone or computer first");
    expect(noAcctHtml).not.toContain("link-check-code");
    expect(noAcctHtml).not.toContain('id="agent-approve-btn"');
    expect(noAcctHtml).toContain("result=denied");

    // 3. Attach a bundle -> consent page shows choices, switch, operator notice, Approve & Cancel, and relay in CSP.
    const sample = makeSampleBundle("https://relay.killjoy.day");
    expect((await b.fetch("/api/bundle", { method: "PUT", json: { mode: "service", bundle: sample } })).status).toBe(200);

    const consentRes = await b.fetch(`/link/${input.id}`, { headers: { accept: "text/html" } });
    expect(consentRes.status).toBe(200);
    const csp = consentRes.headers.get("content-security-policy") ?? "";
    expect(csp).toContain("connect-src 'self' https://relay.killjoy.day");
    const consentHtml = await consentRes.text();
    expect(consentHtml).toContain('data-page="agent-link"');
    expect(consentHtml).toContain("Connect Claude");
    expect(consentHtml).toContain("claude.ai");
    expect(consentHtml).toContain("Whoever runs the connector can read");
    expect(consentHtml).toContain("Everything");
    expect(consentHtml).toContain("Coach");
    expect(consentHtml).toContain("Read and ask");
    expect(consentHtml).toContain("Let it loosen rules itself");
    expect(consentHtml).toContain('id="agent-approve-btn"');
    expect(consentHtml).toContain('id="agent-cancel-btn"');
    expect(consentHtml).toContain("result=denied");
    expect(consentHtml).not.toContain("link-check-code");
    expect(consentHtml).not.toContain("Check code");

    // 4. Agent links refuse bundle uploads.
    const putBundle = await b.fetch(`/v1/links/${input.id}/bundle`, {
      method: "PUT",
      omitOrigin: true,
      json: { box: sealLinkAnswer(linkKey.publicKeyB64, input.id, "{}") },
    });
    expect(putBundle.status).toBe(409);

    // 5. Writing the admitted answer stores the answer box AND creates the Connections row.
    const admittedRecord = {
      relay: sample.relay,
      account: sample.account,
      person: sample.person,
      roots: sample.roots,
      account_secret: sample.account_secret,
      ext_stream: extStreamFor(sample.account, agent.client),
      first_v2: sample.first_v2,
      keepers: [sample.keeper.client],
    };
    const box = sealLinkAnswer(linkKey.publicKeyB64, input.id, JSON.stringify({ admitted: admittedRecord }));
    const putAns = await b.fetch(`/v1/links/${input.id}/answer`, { method: "PUT", json: { box } });
    expect(putAns.status).toBe(201);

    // Connector retrieves and opens the admitted answer box.
    const gotAns = (await (await b.fetch(`/v1/links/${input.id}/answer`)).json()) as { box: string };
    const opened = openLinkAnswer(linkKey.toBytes(), idBytes, gotAns.box);
    expect(opened).toEqual({ kind: "admitted", admitted: admittedRecord });

    // 6. Connection shows on /account and /api/account.
    const apiAcc = (await (await b.fetch("/api/account")).json()) as {
      connections: Array<{ client_id: string; app_name: string; app_host: string; created_at: number }>;
    };
    expect(apiAcc.connections).toHaveLength(1);
    expect(apiAcc.connections[0]).toMatchObject({
      client_id: agent.client,
      app_name: "Claude",
      app_host: "claude.ai",
    });

    const accPageRes = await b.fetch("/account", { headers: { accept: "text/html" } });
    expect(accPageRes.status).toBe(200);
    expect(accPageRes.headers.get("content-security-policy")).toContain("connect-src 'self' https://relay.killjoy.day");
    const accHtml = await accPageRes.text();
    expect(accHtml).toContain("Connections");
    expect(accHtml).toContain("Claude");
    expect(accHtml).toContain("claude.ai");
    expect(accHtml).toContain(agent.client);
    expect(accHtml).toContain("Renew access");
    expect(accHtml).toContain("Disconnect");

    // 7. Connections have no expiry and survive hourly purge.
    await purgeExpired(env.DB, Date.now() + 365 * 24 * 60 * 60 * 1000);
    expect(
      await env.DB.prepare("SELECT COUNT(*) AS n FROM connections WHERE client_id = ?")
        .bind(agent.client)
        .first<{ n: number }>(),
    ).toEqual({ n: 1 });

    // Re-sign in (the +1y purge expired the test session) and DELETE /api/connections/{client_id}.
    await b.signInWithEmail("agent-user@example.com");
    expect((await b.fetch(`/api/connections/${agent.client}`, { method: "DELETE" })).status).toBe(200);
    expect((await b.fetch(`/api/connections/${agent.client}`, { method: "DELETE" })).status).toBe(404);
    const afterDel = (await (await b.fetch("/api/account")).json()) as { connections: unknown[] };
    expect(afterDel.connections).toEqual([]);
  });

  it("removes connection rows when the sign-in is deleted", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("del-conn@example.com");
    const { linkKey, agent, input } = makeAgentLinkInput();
    await exports.default.createAgentLink(input);
    const box = sealLinkAnswer(linkKey.publicKeyB64, input.id, JSON.stringify({ ok: true }));
    expect((await b.fetch(`/v1/links/${input.id}/answer`, { method: "PUT", json: { box } })).status).toBe(201);

    expect(
      await env.DB.prepare("SELECT COUNT(*) AS n FROM connections WHERE client_id = ?")
        .bind(agent.client)
        .first<{ n: number }>(),
    ).toEqual({ n: 1 });

    expect((await b.fetch("/api/account/delete", { method: "POST", json: {} })).status).toBe(200);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM connections").first<{ n: number }>()).toEqual({ n: 0 });
  });
});
