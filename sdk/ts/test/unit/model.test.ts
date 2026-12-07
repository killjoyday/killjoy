// Keeps the TypeScript model in step with the Rust one.
//
// testdata/vectors/model.json holds one sample of every JSON shape the Rust
// model writes, with every field present and every enum variant used (the
// Rust generator fails to compile when a field or variant is added without a
// sample). This test checks both directions:
//
// - Rust has it, TypeScript doesn't: a schema drops keys it doesn't know and
//   rejects variants it doesn't know, so the sample no longer round-trips.
// - TypeScript has it, Rust doesn't: every field and variant a schema
//   declares must be seen in some sample.

import { describe, expect, it } from "vitest";
import {
  Body,
  CORE_EVENTS,
  Envelope,
  GrantPayload,
  PairingRequest,
  PairingResponse,
  RevocationPayload,
  Rule,
  type RuleInput,
  type Schema,
  StreamKeyPayload,
  isCoreEventType,
  validateRule,
} from "../../src/protocol.ts";
import { model } from "../support/vectors.ts";

const cover = new Set<string>();

function roundTrip(schema: Schema<any, any>, sample: unknown, what: string): void {
  expect(schema.parse(sample, what, { cover }), what).toEqual(sample);
}

// model.json also has `person_invites`, `person_answers` and
// `person_admitted`: the messages of inviting another person, which only
// devices send and read, and `prunes`, the prune records only devices sign
// and check, so the SDK has no schemas for them.
const groups: Array<[string, Schema<any, any>, unknown[]]> = [
  ["grants", GrantPayload, model.grants],
  ["revocations", RevocationPayload, model.revocations],
  ["stream_keys", StreamKeyPayload, model.stream_keys],
  ["pairing_requests", PairingRequest, model.pairing_requests],
  ["pairing_responses", PairingResponse, model.pairing_responses],
  ["envelopes", Envelope, model.envelopes],
];

describe("model.json", () => {
  it("has a sample of every core event type, and only of known ones", () => {
    const sampled = new Set(model.bodies.map((body) => body.type));
    expect([...sampled].sort()).toEqual(Object.keys(CORE_EVENTS).sort());
  });

  it("round-trips every Rust sample through the TypeScript schemas", () => {
    for (const [i, body] of model.bodies.entries()) {
      roundTrip(Body, body, `bodies[${i}]`);
      if (!isCoreEventType(body.type)) throw new Error(`unknown type ${body.type}`);
      roundTrip(CORE_EVENTS[body.type], body.data, `bodies[${i}].data (${body.type})`);
    }
    for (const [name, schema, samples] of groups) {
      expect(samples.length, name).toBeGreaterThan(0);
      samples.forEach((sample, i) => roundTrip(schema, sample, `${name}[${i}]`));
    }
  });

  it("sees every field and variant the TypeScript schemas declare", () => {
    const declared = new Set<string>();
    for (const schema of [Body, ...Object.values(CORE_EVENTS), ...groups.map(([, schema]) => schema)]) {
      (schema as Schema<any, any>).keys(declared);
    }
    expect(declared.size).toBeGreaterThan(150);
    expect([...declared].filter((key) => !cover.has(key)).sort()).toEqual([]);
  });

  it("accepts every sample rule as valid", () => {
    const rules = model.bodies.filter((body) => body.type === "core/rule");
    expect(rules.length).toBeGreaterThanOrEqual(3);
    for (const body of rules) validateRule(Rule.parse(body.data));
  });
});

describe("schemas", () => {
  const minimal = {
    id: "r_abcdefghijklmnopqrstuvwxyz",
    kind: "allow",
    owner: "p_abcdefghijklmnopqrstuvwxyz",
    subject: "p_abcdefghijklmnopqrstuvwxyz",
    target: { any: [{ app: "com.android.dialer" }] },
  } satisfies RuleInput;

  it("fill in the defaults the Rust model fills in", () => {
    const rule = Rule.parse(minimal);
    expect(rule).toEqual({
      ...minimal,
      when: "always",
      time: { zone: "device", day_resets: 240 },
      on_silence: { policy: "ignore", after_ms: 900_000 },
      min_version: 1,
      retire: { delay_ms: 0 },
    });
    validateRule(rule);
    expect(GrantPayload.parse({ ...model.grants[1], streams: undefined, issue: undefined, expires_at: undefined }))
      .toMatchObject({ streams: {}, issue: false, expires_at: null });
  });

  it("ignore unknown fields and treat null as absent for optional ones", () => {
    const rule = Rule.parse({ ...minimal, name: null, unless: null, a_future_field: 1 });
    expect(rule).not.toHaveProperty("name");
    expect(rule).not.toHaveProperty("a_future_field");
  });

  it("reject wrong types, unknown variants and malformed ids", () => {
    expect(() => Rule.parse({ ...minimal, kind: "maybe" })).toThrowError(/kind/);
    expect(() => Rule.parse({ ...minimal, id: "r_short" })).toThrowError(/rule id/);
    expect(() => Rule.parse({ ...minimal, target: { some: [] } })).toThrowError(/target/);
    expect(() => Rule.parse({ ...minimal, when: { not: "never" } })).toThrowError(/when\.not/);
    expect(() => Rule.parse({ ...minimal, action: [{ do: "explode" }] })).toThrowError(/action\[0\]\.do/);
    expect(() => CORE_EVENTS["core/usage"].parse({ seconds: "many" })).toThrowError(/seconds/);
    expect(() => CORE_EVENTS["core/usage"].parse({ seconds: -1 })).toThrowError(/seconds/);
    expect(() => CORE_EVENTS["core/usage"].parse({})).toThrowError(/seconds: missing/);
  });

  it("validateRule catches what the types can't", () => {
    const block = Rule.parse(model.bodies.find((body) => body.type === "core/rule")!.data);
    expect(() => validateRule({ ...block, action: [] })).toThrowError(/at least one action/);
    expect(() => validateRule({ ...Rule.parse(minimal), action: [{ do: "inform" }] })).toThrowError(/no action/);
    expect(() => validateRule({ ...block, kind: "allow", action: [] })).toThrowError(/no exit/);
    expect(() => validateRule({ ...block, time: { zone: "device", day_resets: 1440 } })).toThrowError(/day_resets/);
    expect(() => validateRule({ ...block, when: { schedule: { days: [8], start: 0, end: 60 } } })).toThrowError(/1 to 7/);
    expect(() => validateRule({ ...block, when: { schedule: { start: 1440, end: 60 } } })).toThrowError(/minutes/);
    expect(() => validateRule({ ...block, when: { all: [{ not: { between: { from: 5, to: 5 } } }] } })).toThrowError(
      /end after/,
    );
    expect(() =>
      validateRule({
        ...block,
        unless: { when: "always", url: "javascript:alert(1)" },
      }),
    ).toThrowError(/https:\/\//);
    expect(() =>
      validateRule({
        ...block,
        retire: {
          delay_ms: 0,
          or_event: { type: "core/attestation", from: "c_22223333444455556666777722" },
        },
      }),
    ).toThrowError(/app\.<name>\/<event>/);
    const crossTarget = Rule.parse({
      ...block,
      min_version: 1,
      unless: {
        when: {
          aggregate: {
            source: "target_seconds",
            target: { any: [{ category: "reading" }] },
            window: "day",
            cmp: "at_least",
            value: 1800,
          },
        },
        label: "Read 30 minutes",
        url: "https://read.example/",
      },
    });
    expect(() => validateRule(crossTarget)).toThrowError(/min_version 2/);
    validateRule({ ...crossTarget, min_version: 2 });
  });
});
