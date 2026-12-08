// Sealing, signing, verifying and opening events. See "Events" in
// docs/protocol.md.

import { b64, fromB64, fromUtf8, sha256B64, utf8 } from "./encoding.ts";
import { KilljoyError, malformed } from "./errors.ts";
import { hpkeSeal } from "./hpke.ts";
import { CLIENT_ID, EVENT_ID, STREAM_ID } from "./ids.ts";
import { type EncKeyPair, type Identity, checkClient, verifySignatureB64 } from "./keys.ts";
import { Body } from "./model.ts";
import { type Infer, U32_MAX, integer, object, optional, pattern, string } from "./schema.ts";

/** Domain separator for event signatures and the HPKE `info` for event bodies. */
export const EVENT_CONTEXT = "killjoy/event/v1";

/** The longest slot, in characters. */
export const MAX_SLOT_LEN = 64;

/**
 * A slot is 1 to 64 base64url characters. An empty one is refused because it
 * signs the same as no slot at all.
 */
export const SLOT = /^[A-Za-z0-9_-]{1,64}$/;

/**
 * An event as the relay sees it. The body is encrypted. Parsing checks the
 * form of `id`, `stream`, `sender` and `slot`: the signing input joins them
 * with line feeds, so a field that could hold one would let one signature
 * stand for two different envelopes.
 */
export const Envelope = object("Envelope", {
  id: pattern(EVENT_ID, "an event id"),
  stream: pattern(STREAM_ID, "a stream id"),
  sender: pattern(CLIENT_ID, "a client id"),
  /** Which version of the stream key encrypted the body. */
  epoch: integer(0, U32_MAX),
  /** For one stream and sender, a newer event with the same slot replaces the older one. */
  slot: optional(pattern(SLOT, "1 to 64 base64url characters")),
  /** base64url of the HPKE output (`enc || ciphertext`). */
  body: string(),
  /** base64url of the sender's Ed25519 signature. */
  sig: string(),
  /** Per-account counter, set by the relay. */
  seq: optional(integer(0, Number.MAX_SAFE_INTEGER)),
  /** The relay's clock when it accepted the event. */
  received: optional(integer(Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER)),
});
export type Envelope = Infer<typeof Envelope>;

/** An event after its signature has been checked and its body decrypted. */
export interface Decoded {
  id: string;
  stream: string;
  sender: string;
  seq?: number;
  received?: number;
  body: Body;
}

/** The HPKE associated data that binds a body to its envelope. */
export function eventAad(id: string, stream: string, sender: string, epoch: number, slot?: string): string {
  return `${id}\n${stream}\n${sender}\n${epoch}\n${slot ?? ""}`;
}

/**
 * The string the sender signs. `bodySha256B64` is base64url(SHA-256(raw body
 * bytes)), where the raw bytes are `body` decoded.
 */
export function eventSigningInput(
  envelope: Pick<Envelope, "id" | "stream" | "sender" | "epoch" | "slot">,
  bodySha256B64: string,
): string {
  const { id, stream, sender, epoch, slot } = envelope;
  return `${EVENT_CONTEXT}\n${eventAad(id, stream, sender, epoch, slot)}\n${bodySha256B64}`;
}

export interface SealEvent {
  sender: Identity;
  stream: string;
  epoch: number;
  /** The stream's X25519 public key for `epoch`, from a verified stream key record. */
  streamKey: Uint8Array;
  id: string;
  /** The logical key of a replaceable event. The envelope carries `sender.slot(slotKey)`. */
  slotKey?: string | undefined;
  body: Body;
  /** Fixes the HPKE ephemeral key. For test vectors only. */
  ikmE?: Uint8Array | undefined;
}

/**
 * Encrypts `body` to the stream key for `epoch` and signs the envelope.
 * `seq` and `received` are left for the relay.
 */
export function sealEvent(input: SealEvent): Envelope {
  const { sender, stream, epoch, id } = input;
  const slot = input.slotKey === undefined ? undefined : sender.slot(input.slotKey);
  const body = Body.parse(input.body, "event body");
  const sealed = hpkeSeal(
    input.streamKey,
    EVENT_CONTEXT,
    utf8(eventAad(id, stream, sender.client, epoch, slot)),
    utf8(JSON.stringify(body)),
    input.ikmE,
  );
  const envelope: Envelope = {
    id,
    stream,
    sender: sender.client,
    epoch,
    ...(slot === undefined ? {} : { slot }),
    body: b64(sealed),
    sig: "",
  };
  envelope.sig = sender.signB64(eventSigningInput(envelope, sha256B64(sealed)));
  return Envelope.parse(envelope, "envelope");
}

/**
 * Checks the envelope's signature under `senderKey`, and that the envelope's
 * `sender` is the client id of that key. Whether the sender may append to the
 * stream is a grant question: see `GrantSet.verifyEvent`.
 */
export function verifyEvent(envelope: Envelope, senderKey: Uint8Array): void {
  checkClient(senderKey, envelope.sender);
  const input = eventSigningInput(envelope, sha256B64(fromB64(envelope.body)));
  if (!verifySignatureB64(senderKey, utf8(input), envelope.sig)) {
    throw new KilljoyError("bad_signature", "signature does not verify");
  }
}

/**
 * Decrypts an envelope's body with the stream key of its epoch. This does
 * not check the signature; use `decodeEvent` unless that was done already.
 */
export function openEvent(envelope: Envelope, streamKey: EncKeyPair): Body {
  const { id, stream, sender, epoch, slot } = envelope;
  const plaintext = streamKey.open(EVENT_CONTEXT, utf8(eventAad(id, stream, sender, epoch, slot)), fromB64(envelope.body));
  let raw: unknown;
  try {
    raw = JSON.parse(fromUtf8(plaintext));
  } catch {
    throw malformed("event body", "not JSON");
  }
  return Body.parse(raw, "event body");
}

/** `verifyEvent` then `openEvent`. */
export function decodeEvent(envelope: Envelope, senderKey: Uint8Array, streamKey: EncKeyPair): Decoded {
  verifyEvent(envelope, senderKey);
  const body = openEvent(envelope, streamKey);
  return {
    id: envelope.id,
    stream: envelope.stream,
    sender: envelope.sender,
    ...(envelope.seq === undefined ? {} : { seq: envelope.seq }),
    ...(envelope.received === undefined ? {} : { received: envelope.received }),
    body,
  };
}
