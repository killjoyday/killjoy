import { expect } from "vitest";
import type { Envelope, RelayClient } from "./client";
import { BASE, fetchRelay } from "./helpers";

export type Message = { t: string; [key: string]: any };

/** Opens a subscription and queues what arrives. */
export async function subscribe(client: RelayClient, account: string, after = 0) {
  const response = await fetchRelay(
    new Request(BASE + (await client.subscribePath(account, after)), { headers: { upgrade: "websocket" } }),
  );
  expect(response.status).toBe(101);
  const ws = response.webSocket!;
  const queue: Message[] = [];
  const waiters: Array<(m: Message) => void> = [];
  let closed: { code: number; reason: string } | null = null;
  ws.addEventListener("message", (event) => {
    const message = JSON.parse(event.data as string) as Message;
    const waiter = waiters.shift();
    if (waiter) waiter(message);
    else queue.push(message);
  });
  ws.addEventListener("close", (event) => {
    closed = { code: event.code, reason: event.reason };
  });
  ws.accept();
  return {
    ws,
    next(): Promise<Message> {
      const queued = queue.shift();
      if (queued) return Promise.resolve(queued);
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error("no message within 2s")), 2000);
        waiters.push(message => {
          clearTimeout(timer);
          resolve(message);
        });
      });
    },
    pending: () => queue.length,
    closed: () => closed,
  };
}

export async function frame(client: RelayClient, account: string, id: number, op: "events" | "grants" | "streams", events: Envelope[] = [], time = Date.now()) {
  const body = op === "events" ? JSON.stringify({ events }) : "";
  const path = `/v1/accounts/${account}/${op}`;
  const headers = await client.authHeaders(op === "events" ? "POST" : "GET", path, new TextEncoder().encode(body), time);
  return { t: "request", id, op, time, signature: headers["killjoy-signature"], body };
}
