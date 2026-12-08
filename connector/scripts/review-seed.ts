// Writes the reviewers' sample account (scripts/review-data.ts) and puts it
// in the review sign-in, replacing whatever that sign-in held. Run it before
// each round of directory review (docs/plugins.md, "Reviewer account").
//
//   REVIEW_EMAIL=… REVIEW_CODE=… node scripts/review-seed.ts [accounts-url]
//
// It signs in as the review address on the ordinary typed-code path, so the
// accounts service must have the same two values as Worker secrets. If the
// sign-in already holds an account, it deletes the sign-in first (which
// revokes its copy of the keys) and signs in again: a signup ticket is only
// issued to a sign-in with no account. The old account stays on the relay,
// and an AI app connected to it keeps reading it, so reconnect apps after
// reseeding. Nothing secret is printed.

import { writeReviewAccount } from "./review-data.ts";

const accounts = new URL(process.argv[2] ?? "https://accounts.killjoy.day").origin;
const email = process.env.REVIEW_EMAIL?.trim();
const code = process.env.REVIEW_CODE?.trim();
if (!email || !code) {
  console.error("Set REVIEW_EMAIL and REVIEW_CODE to the accounts service's review sign-in.");
  process.exit(2);
}

const cookies = new Map<string, string>();

async function call(method: string, path: string, body?: unknown): Promise<Response> {
  const res = await fetch(`${accounts}${path}`, {
    method,
    headers: {
      origin: accounts,
      accept: "application/json",
      ...(body === undefined ? {} : { "content-type": "application/json" }),
      cookie: [...cookies].map(([k, v]) => `${k}=${v}`).join("; "),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
    redirect: "manual",
  });
  for (const line of res.headers.getSetCookie()) {
    const [pair = ""] = line.split(";");
    const at = pair.indexOf("=");
    if (at > 0) cookies.set(pair.slice(0, at), pair.slice(at + 1));
  }
  return res;
}

async function expectOk(res: Response, what: string): Promise<Response> {
  if (!res.ok) throw new Error(`${what}: ${res.status} ${await res.text()}`);
  return res;
}

async function signIn(): Promise<void> {
  await expectOk(await call("POST", "/auth/email/start", { email }), "asking for a code");
  await expectOk(await call("POST", "/auth/email/verify", { email, code }), "signing in with the review code");
}

await signIn();
const existing = await call("GET", "/api/bundle");
if (existing.ok) {
  await expectOk(await call("POST", "/api/account/delete", {}), "deleting the old sign-in");
  cookies.clear();
  await signIn();
  console.log("Deleted the review sign-in's old account copy and signed in again.");
} else if (existing.status !== 404) {
  await expectOk(existing, "reading the sign-in's bundle");
}

const ticket = (await (await expectOk(await call("POST", "/api/tickets", {}), "asking for a signup ticket")).json()) as {
  ticket: string;
  relay: string;
};
const account = await writeReviewAccount({ relay: ticket.relay, signupTicket: ticket.ticket });
const bundle = await account.pixel.makeKeeperBundle();
await expectOk(await call("PUT", "/api/bundle", { mode: "service", bundle }), "storing the account in the sign-in");

console.log(`Account ${account.pixel.account} on ${ticket.relay}`);
console.log(`Devices: Pixel ${account.pixel.client}, Laptop ${account.laptop.client}`);
console.log(`Rules: ${account.rules.join(", ")}`);
console.log(`Use on ${account.days[0]} to ${account.days.at(-1)}, held by the review sign-in at ${accounts}.`);
