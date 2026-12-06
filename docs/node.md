# The device node

`mast-node` is the part of a device that isn't platform code. It owns the store, the engine, the keys and the relay connection, and it talks to the platform through the `mast-platform` traits. `mastd` is a thin binary around it; the Android app reaches it through `mast-ffi`.

## Shape

One `Node` value, created with a data directory and a platform. It runs these loops on a tokio runtime:

1. **Observe.** Platform observations go to the tracker, which turns them into `core/usage`, `core/session`, `core/notification` and `core/context` events with labels from the catalogue and the account's mappings.
2. **Record.** Every event the node makes goes through one function: seal it to its stream, store it with its outbox entry in one transaction, and apply it to the engine.
3. **Decide and enforce.** On each foreground change, and whenever the engine says an answer could have changed, ask the engine about the current activity and the blocks in force, pick the first action the platform can enforce, send the directive, and record a receipt.
4. **Send.** Drain the outbox to the relay in batches. Mark each event delivered with the `seq` and `received` the relay assigned, and apply those to the engine.
5. **Receive.** Hold a subscription. For each envelope: find the sender's valid grant, check the signature, decrypt with the stream key, store, apply to the engine, advance the cursor.
6. **Publish state.** Heartbeat every five minutes; contributions and daily totals when they change; capabilities at start. All replaced through slots.

## Standalone mode

A node with no account works the same way with a loopback in place of the relay: "sending" stamps `seq` and `received` from the local clock. Nothing else in the node knows the difference. Moving a standalone device onto an account later is not designed yet.

## Time

The node estimates the relay's clock from `GET /v1/time` at start and on every reconnect, and evaluates rules at `local clock + offset`. A change in offset of more than two minutes between estimates is recorded as a tamper receipt.

## Trust

- An incoming event counts only if its sender has a valid grant at the event's `received` time and the signature verifies. Anything else is dropped and counted.
- Rule capabilities come from the sender's grant and are passed to the engine; the node never decides what a rule event is allowed to do.
- The node never sends plaintext, the account secret or a private key anywhere but the local store.

## Account setup

- **Create:** make an identity, account id, person id and account secret; self-issue the root grant; create the account on the relay; derive the core stream ids; make, announce and self-wrap a key for `summary`, `rules`, `state` and this device's `detail`.
- **Join:** make an identity; put the pairing request in the mailbox; wait for the response; store what it holds; fetch grants, stream key records and wrapped keys; make this device's `detail` stream.
- **Admit:** read the request for a code; issue and register a device grant; wrap every stream key the admitting device holds to the new device; answer the mailbox.
