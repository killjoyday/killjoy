// An account made with grant version 1, as accounts on a relay from before
// version 2 are: its stored grants are seeded straight into the Durable
// Object's tables, in the old form, since the relay no longer registers them.

import { runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { Identity, RelayClient, randomId, signGrant } from "./client";
import type { Account } from "../src/account";
import { BASE, addClient, fetchRelay, newAccount } from "./helpers";

const ALL = { "*": ["append", "read"] as Array<"append" | "read"> };

/** The payload of a signed grant, as the old relay stored it (with its name). */
function decodePayload(grant: string): Record<string, unknown> {
  return JSON.parse(atob(grant.split(".")[0]!.replace(/-/g, "+").replace(/_/g, "/")));
}

/** An account whose only grants are version 1: a root, and a device the root made for another person. */
async function versionOneAccount() {
  const t = await newAccount();
  const root = await Identity.generate();
  const partnerPhone = await Identity.generate();
  const person = randomId("p_");
  const partner = randomId("p_");
  const now = Date.now() - 60_000;
  const rootGrant = await signGrant(root, root, { account: t.account, person, v: 1, kind: "device", streams: ALL, issue: true });
  const partnerGrant = await signGrant(root, partnerPhone, {
    account: t.account,
    person: partner,
    v: 1,
    kind: "device",
    streams: ALL,
    issue: true,
  });
  await runInDurableObject(env.ACCOUNT.getByName(t.account), (_: Account, state) => {
    const sql = state.storage.sql;
    sql.exec("DELETE FROM grants");
    sql.exec("DELETE FROM roots");
    sql.exec("INSERT INTO roots (sign_key) VALUES (?)", root.signKey);
    for (const [grant, client, at] of [
      [rootGrant, root.client, now],
      [partnerGrant, partnerPhone.client, now + 1],
    ] as const) {
      sql.exec(
        "INSERT INTO grants (value, client, payload, registered_at) VALUES (?, ?, ?, ?)",
        grant,
        client,
        JSON.stringify({ ...decodePayload(grant), name: "old" }),
        at,
      );
    }
  });
  return {
    account: t.account,
    person,
    partner,
    root: { identity: root, client: new RelayClient(BASE, root, fetchRelay) },
    partnerPhone: { identity: partnerPhone, client: new RelayClient(BASE, partnerPhone, fetchRelay) },
  };
}

describe("an account made with version 1 grants", () => {
  it("keeps its version 1 grants valid, and takes only version 2 from then on", async () => {
    const a = await versionOneAccount();
    expect((await a.root.client.getAccount(a.account)).status).toBe(200);
    expect((await a.partnerPhone.client.getAccount(a.account)).status).toBe(200);
    const t = { account: a.account, who: { person: a.person, person_key: null } };

    // No new version 1 grant, even from the root.
    await addClient(t, a.root, { v: 1, kind: "device", issue: true, streams: ALL }, 400);
    // A device of the root's person, keyless like the person: the account's first version 2 grant.
    const laptop = await addClient(t, a.root, { kind: "device", issue: true, streams: ALL });
    expect((await laptop.client.getAccount(a.account)).status).toBe(200);
    // The old grants are still valid after it.
    expect((await a.root.client.getAccount(a.account)).status).toBe(200);
    expect((await a.partnerPhone.client.getAccount(a.account)).status).toBe(200);

    // The partner's own device adds clients for the partner.
    const agent = await addClient(t, a.partnerPhone, { kind: "agent", person: a.partner, person_key: null });
    expect((await agent.client.getAccount(a.account)).status).toBe(200);
    // The root can no longer add one for the partner, who has no key to sign with.
    await addClient(t, a.root, { kind: "app", person: a.partner, person_key: null }, 403);
  });
});
