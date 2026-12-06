import { describe, expect, it } from "vitest";
import {
  b64,
  base32,
  eventIdTime,
  fromB64,
  fromBase32,
  Identity,
  newAccountId,
  newEventId,
  newExtStreamId,
  newRuleId,
  personIdFor,
  sha256B64,
  ulid,
  utf8,
  ACCOUNT_ID,
  EVENT_ID,
  PERSON_ID,
  RULE_ID,
  STREAM_ID,
} from "../../src/protocol.ts";

describe("encodings", () => {
  it("base64url is unpadded and strict", () => {
    expect(b64(Uint8Array.of(0xfb, 0xff))).toBe("-_8");
    expect(fromB64("-_8")).toEqual(Uint8Array.of(0xfb, 0xff));
    expect(() => fromB64("-_8=")).toThrow();
    expect(() => fromB64("+/8")).toThrow();
    // Non-zero trailing bits would give a second encoding of the same bytes.
    expect(() => fromB64("-_9")).toThrow();
    expect(() => fromB64("A")).toThrow();
    expect(fromB64("")).toEqual(new Uint8Array());
  });

  it("base64url round-trips every length", () => {
    for (let length = 0; length < 70; length++) {
      const bytes = Uint8Array.from({ length }, (_, i) => (i * 37 + length) & 0xff);
      expect(fromB64(b64(bytes))).toEqual(bytes);
    }
  });

  it("base32 is lower case and unpadded", () => {
    expect(base32(utf8("hello"))).toBe("nbswy3dp");
    expect(fromBase32("nbswy3dp")).toEqual(utf8("hello"));
    expect(() => fromBase32("NBSWY3DP")).toThrow();
    expect(() => fromBase32("nbswy3d1")).toThrow();
    expect(base32(new Uint8Array(16))).toHaveLength(26);
    for (let length = 0; length < 40; length++) {
      const bytes = Uint8Array.from({ length }, (_, i) => (i * 91 + length) & 0xff);
      expect(fromBase32(base32(bytes))).toEqual(bytes);
    }
    // "ab" decodes to one byte with non-zero bits left over.
    expect(() => fromBase32("ab")).toThrow();
  });

  it("SHA-256 matches a known value", () => {
    expect(sha256B64(new Uint8Array())).toBe("47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU");
  });
});

describe("identifiers", () => {
  it("ids are well formed and random ones distinct", () => {
    expect(newAccountId()).toMatch(ACCOUNT_ID);
    expect(personIdFor(Identity.generate().signKey)).toMatch(PERSON_ID);
    expect(newRuleId()).toMatch(RULE_ID);
    expect(newExtStreamId()).toMatch(STREAM_ID);
    expect(newAccountId()).not.toBe(newAccountId());
  });

  it("ULIDs match the spec and sort by time", () => {
    // The ULID spec's example id 01ARZ3NDEKTSV4RRFFQ69G5FAV has time 1469922850259.
    expect(ulid(1_469_922_850_259, new Uint8Array(10))).toBe("01ARZ3NDEK0000000000000000");
    expect(ulid(0, new Uint8Array(10).fill(0xff))).toBe("0000000000ZZZZZZZZZZZZZZZZ");
    const id = newEventId(1_796_500_000_000);
    expect(id).toMatch(EVENT_ID);
    expect(eventIdTime(id)).toBe(1_796_500_000_000);
    expect(newEventId(1_796_500_000_001) > ulid(1_796_500_000_000, new Uint8Array(10).fill(0xff))).toBe(true);
    // Times outside 48 bits are clamped.
    expect(ulid(-5, new Uint8Array(10))).toBe("00000000000000000000000000");
    expect(ulid(2 ** 60, new Uint8Array(10))).toBe("7ZZZZZZZZZ0000000000000000");
  });
});
