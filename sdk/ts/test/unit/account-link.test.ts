import { describe, expect, it } from "vitest";
import {
  AccountLink,
  AccountsClient,
  DEFAULT_ACCOUNTS_URL,
  EncKeyPair,
  RelayError,
  sealLinkAnswer,
} from "../../src/index.ts";

describe("AccountLink and AccountsClient", () => {
  it("generates a 26-char base32 id and ABC-DEF check code", () => {
    const link = AccountLink.generate();
    expect(link.id).toMatch(/^[a-z2-7]{26}$/);
    expect(link.checkCode).toMatch(/^[A-Z2-7]{3}-[A-Z2-7]{3}$/);
    expect(link.idBytes.length).toBe(16);
    link.zeroize();
  });

  it("talks to the three link endpoints via fetch", async () => {
    const stored = new Map<string, { box?: string; bundle?: string }>();
    const fetch: typeof globalThis.fetch = async (input, init) => {
      const url = new URL(String(input));
      const method = init?.method ?? "GET";
      if (method === "POST" && url.pathname === "/v1/links") {
        const body = JSON.parse(new TextDecoder().decode(init?.body as Uint8Array));
        stored.set(body.id, {});
        return new Response("{}", { status: 201, headers: { "content-type": "application/json" } });
      }
      const answerMatch = url.pathname.match(/^\/v1\/links\/([^/]+)\/answer$/);
      if (method === "GET" && answerMatch) {
        const entry = stored.get(answerMatch[1]!);
        if (!entry?.box) {
          return new Response(JSON.stringify({ error: { code: "not_found", message: "waiting" } }), {
            status: 404,
            headers: { "content-type": "application/json" },
          });
        }
        return new Response(JSON.stringify({ box: entry.box }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      const bundleMatch = url.pathname.match(/^\/v1\/links\/([^/]+)\/bundle$/);
      if (method === "PUT" && bundleMatch) {
        const entry = stored.get(bundleMatch[1]!);
        if (!entry) {
          return new Response(JSON.stringify({ error: { code: "not_found", message: "missing" } }), {
            status: 404,
            headers: { "content-type": "application/json" },
          });
        }
        const body = JSON.parse(new TextDecoder().decode(init?.body as Uint8Array));
        entry.bundle = body.box;
        return new Response("{}", { status: 200, headers: { "content-type": "application/json" } });
      }
      return new Response("not found", { status: 404 });
    };

    const client = new AccountsClient({ baseUrl: "https://accounts.example", fetch });
    expect(new AccountsClient().baseUrl).toBe(DEFAULT_ACCOUNTS_URL);

    const link = AccountLink.generate();
    expect(client.linkUrl(link.id)).toBe(`https://accounts.example/link/${link.id}`);

    await client.createLink({
      id: link.id,
      key: link.publicKeyB64,
      name: "Web app",
      kind: "app",
      purpose: "join",
    });

    await expect(client.getLinkAnswer(link.id)).rejects.toMatchObject({
      relayCode: "not_found",
    } satisfies Partial<RelayError>);

    const pageKey = EncKeyPair.generate();
    const answerBox = sealLinkAnswer(link.publicKey, link.idBytes, {
      attach: { key: pageKey.publicKeyB64 },
    });
    stored.get(link.id)!.box = answerBox;

    const gotBox = await client.getLinkAnswer(link.id);
    const opened = link.openAnswer(gotBox);
    expect(opened).toEqual({ kind: "attach", attach: { key: pageKey.publicKeyB64 } });

    await client.putLinkBundle(link.id, "opaque-box");
    expect(stored.get(link.id)!.bundle).toBe("opaque-box");
  });

  it("sends optional return on POST /v1/links and ?code= on GET /v1/links/{id}/answer", async () => {
    let seenReturn: string | undefined;
    let seenCode: string | null = null;
    const link = AccountLink.generate();
    const pageKey = EncKeyPair.generate();
    const box = sealLinkAnswer(link.publicKey, link.idBytes, {
      attach: { key: pageKey.publicKeyB64 },
    });

    const fetch: typeof globalThis.fetch = async (input, init) => {
      const url = new URL(String(input));
      if (init?.method === "POST" && url.pathname === "/v1/links") {
        const body = JSON.parse(new TextDecoder().decode(init.body as Uint8Array)) as { return?: string };
        seenReturn = body.return;
        return new Response("{}", { status: 201, headers: { "content-type": "application/json" } });
      }
      if ((init?.method ?? "GET") === "GET" && url.pathname === `/v1/links/${link.id}/answer`) {
        seenCode = url.searchParams.get("code");
        if (seenCode !== "one-time-secret") {
          return new Response(JSON.stringify({ error: { code: "not_found", message: "waiting" } }), {
            status: 404,
            headers: { "content-type": "application/json" },
          });
        }
        return new Response(JSON.stringify({ box }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response("not found", { status: 404 });
    };

    const client = new AccountsClient({ baseUrl: "https://accounts.example", fetch });
    await client.createLink({
      id: link.id,
      key: link.publicKeyB64,
      name: "Web app",
      kind: "app",
      purpose: "join",
      return: "https://app.killjoy.day/",
    });
    expect(seenReturn).toBe("https://app.killjoy.day/");

    await expect(client.getLinkAnswer(link.id)).rejects.toMatchObject({ relayCode: "not_found" });
    expect(seenCode).toBeNull();

    const got = await client.getLinkAnswer(link.id, "one-time-secret");
    expect(seenCode).toBe("one-time-secret");
    expect(link.openAnswer(got)).toEqual({ kind: "attach", attach: { key: pageKey.publicKeyB64 } });

    // Reconstructing from secretKeyBytes() opens the same box.
    const rawSecret = link.secretKeyBytes();
    const restored = AccountLink.fromParts(link.idBytes, EncKeyPair.fromBytes(rawSecret));
    rawSecret.fill(0);
    expect(restored.openAnswer(got)).toEqual({ kind: "attach", attach: { key: pageKey.publicKeyB64 } });
    restored.zeroize();
    link.zeroize();
  });
});
