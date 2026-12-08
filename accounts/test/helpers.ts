import { env, exports } from "cloudflare:workers";
import migration0001 from "../migrations/0001_initial.sql?raw";
import migration0002 from "../migrations/0002_agent_links_and_connections.sql?raw";
import migration0003 from "../migrations/0003_same_device_links.sql?raw";
import migration0004 from "../migrations/0004_email_link_browser.sql?raw";
import { b64, base32, randomBytes, sha256, utf8 } from "../src/encoding";
import { ed25519 } from "@noble/curves/ed25519.js";
import { EncKeyPair, Identity } from "../../sdk/ts/src/keys.ts";

export const ORIGIN = "https://accounts.test";

let migrated = false;

export async function ensureMigrated(): Promise<void> {
  if (migrated) return;
  for (const sql of [migration0001, migration0002, migration0003, migration0004]) {
    const statements = sql
      .split(";")
      .map((s) => s.replace(/--[^\n]*/g, "").trim())
      .filter(Boolean);
    for (const stmt of statements) {
      await env.DB.prepare(stmt).run();
    }
  }
  migrated = true;
}

export async function resetDb(): Promise<void> {
  await ensureMigrated();
  const tables = [
    "connections",
    "bundles",
    "sessions",
    "passkeys",
    "identities",
    "email_codes",
    "links",
    "signup_tickets",
    "oauth_states",
    "webauthn_challenges",
    "dev_outbox",
    "users",
  ];
  await env.DB.batch(tables.map((t) => env.DB.prepare(`DELETE FROM ${t}`)));
}

/** Simple cookie jar for simulating a browser across requests in tests. */
export class TestBrowser {
  readonly cookies = new Map<string, string>();
  readonly origin: string;

  constructor(origin = ORIGIN) {
    this.origin = origin;
  }

  private cookieHeader(): string {
    return Array.from(this.cookies.entries())
      .map(([k, v]) => `${k}=${v}`)
      .join("; ");
  }

  private absorbSetCookies(res: Response): void {
    const rawList =
      typeof res.headers.getSetCookie === "function"
        ? res.headers.getSetCookie()
        : res.headers.get("set-cookie")
          ? [res.headers.get("set-cookie")!]
          : [];
    for (const raw of rawList) {
      const [pair, ...attrs] = raw.split(";").map((s) => s.trim());
      if (!pair) continue;
      const eq = pair.indexOf("=");
      if (eq <= 0) continue;
      const name = pair.slice(0, eq);
      const value = pair.slice(eq + 1);
      const maxAge = attrs.find((a) => a.toLowerCase().startsWith("max-age="));
      if (maxAge && maxAge.split("=")[1] === "0") {
        this.cookies.delete(name);
      } else if (value === "") {
        this.cookies.delete(name);
      } else {
        this.cookies.set(name, value);
      }
    }
  }

  async fetch(
    path: string,
    init: {
      method?: string;
      headers?: Record<string, string>;
      body?: string;
      json?: unknown;
      omitOrigin?: boolean;
    } = {},
  ): Promise<Response> {
    const method = init.method ?? "GET";
    const headers = new Headers(init.headers);
    if (this.cookies.size > 0 && !headers.has("cookie")) {
      headers.set("cookie", this.cookieHeader());
    }
    if (!init.omitOrigin && method !== "GET" && method !== "HEAD" && !headers.has("origin")) {
      headers.set("origin", this.origin);
    }
    let body = init.body;
    if (init.json !== undefined) {
      headers.set("content-type", "application/json");
      if (!headers.has("accept")) headers.set("accept", "application/json");
      body = JSON.stringify(init.json);
    }
    const req = new Request(`${this.origin}${path}`, {
      method,
      headers,
      body,
      redirect: "manual",
    });
    const res = await exports.default.fetch(req);
    this.absorbSetCookies(res);
    return res;
  }

  async signInWithEmail(email: string, next = "/account"): Promise<{ code: string; linkUrl: string }> {
    const start = await this.fetch("/auth/email/start", {
      method: "POST",
      json: { email, next },
    });
    if (start.status !== 200) throw new Error(`email start failed: ${start.status}`);
    const outboxRes = await this.fetch("/__dev/outbox");
    const { messages } = (await outboxRes.json()) as {
      messages: Array<{ to_email: string; text_body: string; html_body: string }>;
    };
    const msg = messages.find((m) => m.to_email === email.toLowerCase());
    if (!msg) throw new Error("email not found in dev outbox");
    const codeMatch = msg.text_body.match(/\b(\d{6})\b/);
    const linkMatch = msg.text_body.match(/https?:\/\/\S+/);
    if (!codeMatch || !linkMatch) throw new Error("could not extract code or link");

    const verify = await this.fetch("/auth/email/verify", {
      method: "POST",
      json: { email, code: codeMatch[1] },
    });
    if (verify.status !== 200) throw new Error(`email verify failed: ${verify.status}`);
    return { code: codeMatch[1]!, linkUrl: linkMatch[0]! };
  }
}

export function makeSampleBundle(relay = "https://relay.killjoy.day") {
  const accountId = "a_" + base32(randomBytes(16));
  const personSeed = randomBytes(32);
  const personPub = ed25519.getPublicKey(personSeed);
  const personId = "p_" + base32(sha256(personPub).subarray(0, 16));
  const root = Identity.generate();
  const keeperSignSeed = randomBytes(32);
  const keeperEnc = EncKeyPair.generate();
  const keeper = Identity.fromSeeds(keeperSignSeed, keeperEnc.toBytes());

  const grantPayload = {
    v: 2,
    account: accountId,
    client: keeper.client,
    sign_key: keeper.signKeyB64,
    enc_key: keeper.encKeyB64,
    kind: "device",
    person: personId,
    person_key: b64(personPub),
    streams: { "*": ["append", "read"] },
    rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
    issue: true,
    issued_at: Date.now(),
    expires_at: null,
    issuer: root.client,
  };
  const payloadB64 = b64(utf8(JSON.stringify(grantPayload)));
  const grantSig = root.signB64(`killjoy/grant/v2\n${payloadB64}`);

  return {
    v: 1 as const,
    relay,
    account: accountId,
    roots: [root.signKeyB64],
    account_secret: b64(randomBytes(32)),
    person: personId,
    first_v2: Date.now(),
    keeper: {
      client: keeper.client,
      sign_key: b64(keeperSignSeed),
      enc_key: b64(keeperEnc.toBytes()),
      grant: `${payloadB64}.${grantSig}`,
    },
  };
}
