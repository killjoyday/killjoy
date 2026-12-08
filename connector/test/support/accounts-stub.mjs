// Stub killjoy-accounts Worker for testing the connector's sign-in flow over the
// real ACCOUNTS Workers RPC service binding (`docs/connector.md`, "By signing in").

import { WorkerEntrypoint } from "cloudflare:workers";

const links = new Map();
const answers = new Map();

export default class AccountsStub extends WorkerEntrypoint {
  async createAgentLink(params) {
    if (!params || typeof params !== "object") {
      throw new Error("params must be an object");
    }
    const { id, key, client, sign_key, enc_key, app, return_to } = params;
    if (
      typeof id !== "string" ||
      typeof key !== "string" ||
      typeof client !== "string" ||
      typeof sign_key !== "string" ||
      typeof enc_key !== "string" ||
      !app ||
      typeof app.name !== "string" ||
      typeof app.host !== "string" ||
      typeof return_to !== "string"
    ) {
      throw new Error("invalid createAgentLink arguments");
    }
    const record = {
      id,
      key,
      client,
      sign_key,
      enc_key,
      app: { name: app.name, host: app.host },
      return_to,
      expiresAt: Date.now() + 10 * 60 * 1000,
    };
    links.set(id, record);
    return { id, expiresAt: record.expiresAt };
  }

  async fetch(request) {
    const url = new URL(request.url);
    const parts = url.pathname.split("/").filter(Boolean);

    // Public-style link answer endpoints used by the consent page and connector.
    if (parts.length === 4 && parts[0] === "v1" && parts[1] === "links" && parts[3] === "answer") {
      const id = parts[2];
      if (!links.has(id)) {
        return Response.json({ error: { code: "not_found", message: "link not found" } }, { status: 404 });
      }
      if (request.method === "PUT") {
        const body = await request.json();
        if (!body || typeof body.box !== "string") {
          return Response.json({ error: { code: "bad_request", message: "missing box" } }, { status: 400 });
        }
        answers.set(id, body.box);
        return Response.json({ ok: true }, { status: 201 });
      }
      if (request.method === "GET") {
        const box = answers.get(id);
        if (!box) {
          return Response.json({ error: { code: "not_found", message: "nothing here yet" } }, { status: 404 });
        }
        return Response.json({ box }, { status: 200 });
      }
    }

    // Test-only inspection route so the test can read what createAgentLink received.
    if (request.method === "GET" && parts.length === 3 && parts[0] === "__test" && parts[1] === "links") {
      const link = links.get(parts[2]);
      if (!link) return Response.json({ error: "not_found" }, { status: 404 });
      return Response.json(link, { status: 200 });
    }

    return new Response("Not Found", { status: 404 });
  }
}
