# @killjoy/client

A TypeScript client for [Killjoy](../../docs/spec.md). It lets an app or an agent join someone's Killjoy account with a limited grant, read the events that grant allows, and add its own.

The core uses only standard web APIs (`fetch`, `WebSocket`, `crypto.getRandomValues`), and its tests run in Node, in Chromium and in workerd, the Cloudflare Workers runtime. It should run in Deno and Bun too, which is not tested. The examples run their TypeScript directly and need Node 22.18 or later. Everything is end-to-end encrypted: the relay stores and forwards, and never sees an event's content.

The package name is a placeholder and the package is not published. The name is set in `package.json` and repeated in `PACKAGE_NAME` in `src/index.ts`.

## Five-minute start

You need a relay and a device to admit you. For development, run both locally:

```sh
# Terminal 1: a relay
cd relay && pnpm install && echo 'SIGNUP_TOKEN=test' > .dev.vars
pnpm exec wrangler dev --port 8794

# Terminal 2: a stand-in device with a throwaway account
cd sdk/ts && pnpm install
node examples/dev-device.ts http://127.0.0.1:8794
```

Then write a client:

```ts
import { KilljoyClient } from "@killjoy/client";
import { FileStorage } from "@killjoy/client/file";

// The client's keys live in this file. Keep it private.
const client = await KilljoyClient.open({ storage: new FileStorage("./my-app.killjoy.json") });

if (client.state !== "joined") {
  const pairing = await client.startPairing({
    relay: "http://127.0.0.1:8794",
    name: "My app", // shown to the person admitting you
    kind: "app", // or "agent"
  });
  console.log(`Enter this code on your device: ${pairing.formatted}`);
  await client.waitForAdmission();
}

console.log(client.access().describe());
```

Run it and type the code it prints into the device terminal. From then on the client is joined, and stays joined across restarts.

Add an event of your own:

```ts
await client.publish("app.workout/finished", { minutes: 35, kind: "run" });
```

Read what you were allowed to read:

```ts
for await (const event of client.events({ streams: ["summary"], types: ["core/total"] })) {
  // event.data is typed: { day, category?, service?, seconds }
  console.log(event.senderKind, event.data.day, event.data.category, event.data.seconds);
}
```

Follow the account live. The connection is kept up and resumed for you:

```ts
for await (const event of client.live({ streams: ["summary"] })) {
  console.log(event.type, event.data);
}
```

Suggest a change. It does nothing until the person confirms it on a device:

```ts
await client.propose({
  add: {
    kind: "block",
    target: { any: [{ category: "video" }] },
    when: { schedule: { start: 22 * 60, end: 6 * 60 } },
    action: [{ do: "block" }],
  },
  reason: "You asked me to keep evenings clear.",
});
```

If the grant has rule capabilities, add a block directly (`addAllow` and `retire` work the same way when the grant allows them):

```ts
import { NotAllowedError } from "@killjoy/client";

try {
  await client.addBlock({
    target: { any: [{ category: "video" }] },
    action: [{ do: "block" }],
    retire: { delay_ms: 12 * 3_600_000 },
  });
} catch (error) {
  if (error instanceof NotAllowedError) {
    console.log(error.needs); // what it would have taken
    console.log(error.has); // what the grant allows
  } else throw error;
}
```

## Examples

Runnable, in `examples/`. Each prints a pairing code on its first run.

| File | What it shows |
|---|---|
| `workout-logger.ts` | An app publishing `app.workout/finished`, and the "earn it" rule that counts those events. |
| `usage-agent.ts` | An agent following usage totals, then adding a limit if its grant allows or proposing one if not. |
| `today.ts` | A read-only script printing today's usage by category. |
| `dev-device.ts` | A stand-in device that admits the others against a local relay. |

```sh
export KILLJOY_RELAY=http://127.0.0.1:8794
node examples/workout-logger.ts 35 run
node examples/today.ts
node examples/usage-agent.ts 60     # admit it with "<code> agent" to let it add blocks
```

## What is in the package

| Import | Contents |
|---|---|
| `@killjoy/client` | `KilljoyClient`, `RelayClient`, the storage interface with memory and IndexedDB adapters, and the protocol layer. |
| `@killjoy/client/protocol` | The protocol layer alone: keys, ids, grants, sealing and opening events, request signing, pairing, the event and rule types. No network. |
| `@killjoy/client/file` | `FileStorage`, the one module that needs Node APIs. |
| `@killjoy/client/testing` | `TestDevice`, an account's device for tests: creates accounts, admits clients, revokes them, rotates keys. |

Errors are `KilljoyError` with a stable `code`. `RelayError` adds the relay's own code and HTTP status; `NotAllowedError` says what a grant lacks. See [docs/sdk.md](../../docs/sdk.md) for the concepts: what a grant lets a client do, how to ask for one, and how to keep the identity safe.

## Dependencies

Three, all by the same author, audited, with no dependencies of their own:

- `@noble/curves`: Ed25519 signatures and X25519 key agreement.
- `@noble/ciphers`: ChaCha20-Poly1305.
- `@noble/hashes`: SHA-256, HMAC and HKDF.

WebCrypto was not used for these because it is not the same everywhere: Ed25519 and X25519 arrived in browsers only recently, ChaCha20-Poly1305 is not in WebCrypto at all, and every WebCrypto call is asynchronous, which would make each protocol function asynchronous. Random bytes do come from WebCrypto (`crypto.getRandomValues`).

HPKE (RFC 9180, base mode, X25519 with HKDF-SHA256 and ChaCha20-Poly1305) is about sixty lines in `src/hpke.ts` on top of those primitives, rather than a fourth dependency. The HPKE packages available bundle their own copies of the same primitives. The implementation is checked against the RFC's own test vector and reproduces the Rust core's output byte for byte.

## Developing

```sh
pnpm install
pnpm typecheck        # the core is checked without Node's types, so a Node-only API fails
pnpm test             # unit tests in Node, including every file in testdata/vectors
pnpm test:browser     # the same in Chromium (first: pnpm exec playwright install chromium)
pnpm test:workerd     # unit and relay-backed tests inside workerd
pnpm test:live        # relay-backed tests in Node and Chromium, the examples, Rust interop and a real node
pnpm build            # dist/
pnpm size             # bundle size
```

The relay-backed tests use a relay at `http://127.0.0.1:8794` and start one from `relay/` if nothing answers there (set up `relay/` as in the five-minute start). `KILLJOY_TEST_RELAY` and `KILLJOY_TEST_SIGNUP_TOKEN` point them elsewhere.

The Rust interop tests need the `killjoy-interop` binary: `rcargo --pull killjoy-interop build -p killjoy-interop` at the repository root.

`test/interop/killjoyd.test.ts` has a real device node admit the SDK. It starts `killjoyd` with its scripted test platform (nothing on the desktop is observed or enforced), on a socket under `$XDG_RUNTIME_DIR` and a data directory under `.scratch-killjoyd-*`, both removed afterwards, and never reads your own Killjoy configuration. Through the `killjoy` command it creates an account on the test relay, admits an agent with `killjoy pair accept <code> --kind agent --read summary,rules --write rules --rule-cap add-block:24h` and an app with `--kind app`, and checks from both sides: the agent reads only the streams it was granted, its block within the cap is enforced (`killjoy decide`) and one over the cap is dropped (`killjoy status` counts it), the app's event arrives untrusted (`killjoy events`), a proposal shows in `killjoy proposals` and `killjoy proposal accept` makes the change, and `killjoy device revoke` ends the agent with a `revoked` error. It needs the `killjoyd` and `killjoy` binaries: `rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli` at the repository root. To run it alone against a relay already started on port 8794:

```sh
pnpm exec vitest run --config vitest.live.config.ts test/interop/killjoyd.test.ts
```

The event and rule types in `src/model.ts` are checked against the Rust model through `testdata/vectors/model.json`, which the Rust core generates with one sample of every type and every enum variant. `test/unit/model.test.ts` fails if a field or variant exists on one side only.
