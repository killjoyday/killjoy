// A small schema library: each schema checks a JSON value from outside and
// gives the TypeScript type of what it accepts, so the wire types and their
// runtime checks can't drift apart. It mirrors how the Rust model's serde
// derives read JSON: unknown object keys are ignored (a type only ever gains
// optional fields), `null` counts as absent for an optional field, and
// defaults are filled in.
//
// Each schema can also list "coverage keys" (every field and variant it
// declares) and record the ones a parse touches. test/unit/model.test.ts uses
// that to prove the Rust samples in testdata/vectors/model.json exercise
// everything declared here, which is what makes drift fail a test.

import { malformed } from "./errors.ts";

export interface ParseContext {
  /** When set, every field and variant seen during a parse is added. */
  cover?: Set<string>;
}

export interface Schema<Out, In = Out> {
  /** Checks `value` and returns it with unknown keys dropped and defaults filled in. */
  parse(value: unknown, path?: string, ctx?: ParseContext): Out;
  /** Adds every coverage key this schema can produce. */
  keys(into: Set<string>, visited?: Set<unknown>): void;
  /** How the field behaves inside an object: may be absent, or has a default. */
  readonly mode?: "optional" | "defaulted";
  readonly fallback?: () => Out;
  /** Carries the input type; never set. */
  readonly __in?: In;
}

export type Infer<S> = S extends Schema<infer Out, infer _In> ? Out : never;
export type InferInput<S> = S extends Schema<infer _Out, infer In> ? In : never;

type Fields = Record<string, Schema<any, any>>;
type Simplify<T> = { [K in keyof T]: T[K] } & {};
type KeysWithMode<F extends Fields, M> = { [K in keyof F]: F[K] extends { readonly mode: M } ? K : never }[keyof F];
type ObjectOut<F extends Fields> = Simplify<
  { [K in Exclude<keyof F, KeysWithMode<F, "optional">>]: Infer<F[K]> } & {
    [K in KeysWithMode<F, "optional">]?: Infer<F[K]>;
  }
>;
type ObjectIn<F extends Fields> = Simplify<
  { [K in Exclude<keyof F, KeysWithMode<F, "optional" | "defaulted">>]: InferInput<F[K]> } & {
    [K in KeysWithMode<F, "optional" | "defaulted">]?: InferInput<F[K]> | undefined;
  }
>;

function fail(path: string, detail: string): never {
  throw malformed(path === "" ? "value" : path, detail);
}

function leaf<T>(check: (value: unknown, path: string) => T): Schema<T> {
  return { parse: (value, path = "") => check(value, path), keys: () => {} };
}

export function string(): Schema<string> {
  return leaf((value, path) => (typeof value === "string" ? value : fail(path, "expected a string")));
}

/** A string matching `pattern`, such as an id. */
export function pattern(regex: RegExp, what: string): Schema<string> {
  return leaf((value, path) =>
    typeof value === "string" && regex.test(value) ? value : fail(path, `expected ${what}`),
  );
}

export function boolean(): Schema<boolean> {
  return leaf((value, path) => (typeof value === "boolean" ? value : fail(path, "expected a boolean")));
}

/** An integer between `min` and `max`, both inclusive. */
export function integer(min: number, max: number): Schema<number> {
  return leaf((value, path) =>
    typeof value === "number" && Number.isSafeInteger(value) && value >= min && value <= max
      ? value
      : fail(path, `expected an integer from ${min} to ${max}`),
  );
}

export const U8_MAX = 0xff;
export const U16_MAX = 0xffff;
export const U32_MAX = 0xffff_ffff;

/** A finite number. */
export function number(): Schema<number> {
  return leaf((value, path) =>
    typeof value === "number" && Number.isFinite(value) ? value : fail(path, "expected a number"),
  );
}

/** Any JSON value, passed through unchecked. */
export function json(): Schema<unknown> {
  return leaf((value) => value);
}

/** One of a fixed set of strings. */
export function enumOf<const V extends readonly string[]>(name: string, values: V): Schema<V[number]> {
  return {
    parse(value, path = "", ctx) {
      if (typeof value !== "string" || !values.includes(value)) {
        fail(path, `expected one of ${values.join(", ")}`);
      }
      ctx?.cover?.add(`${name}=${value}`);
      return value;
    },
    keys(into) {
      for (const value of values) into.add(`${name}=${value}`);
    },
  };
}

export function array<Out, In>(item: Schema<Out, In>): Schema<Out[], In[]> {
  return {
    parse(value, path = "", ctx) {
      if (!Array.isArray(value)) fail(path, "expected an array");
      return value.map((entry, i) => item.parse(entry, `${path}[${i}]`, ctx));
    },
    keys: (into, visited) => item.keys(into, visited),
  };
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** A map from any string to `item`, with keys sorted as the Rust core sorts them. */
export function record<Out, In>(item: Schema<Out, In>): Schema<Record<string, Out>, Record<string, In>> {
  return {
    parse(value, path = "", ctx) {
      if (!isObject(value)) fail(path, "expected an object");
      const out: Record<string, Out> = {};
      for (const key of Object.keys(value).sort()) out[key] = item.parse(value[key], `${path}.${key}`, ctx);
      return out;
    },
    keys: (into, visited) => item.keys(into, visited),
  };
}

/** May be absent. `null` counts as absent, and the key is left out of the result. */
export function optional<Out, In>(inner: Schema<Out, In>): Schema<Out, In> & { readonly mode: "optional" } {
  return { parse: inner.parse.bind(inner), keys: inner.keys.bind(inner), mode: "optional" };
}

/** May be absent on input; the result always has it, `fallback()` when it was absent. */
export function withDefault<Out, In>(
  inner: Schema<Out, In>,
  fallback: () => NoInfer<Out>,
): Schema<Out, In> & { readonly mode: "defaulted" } {
  return { parse: inner.parse.bind(inner), keys: inner.keys.bind(inner), mode: "defaulted", fallback };
}

/** May be `null`. Absent on input counts as `null`; the result always has the key. */
export function nullable<Out, In>(
  inner: Schema<Out, In>,
): Schema<Out | null, In | null> & { readonly mode: "defaulted" } {
  return {
    parse: (value, path, ctx) => (value === null ? null : inner.parse(value, path, ctx)),
    keys: inner.keys.bind(inner),
    mode: "defaulted",
    fallback: () => null,
  };
}

function parseFields<F extends Fields>(
  name: string,
  fields: F,
  value: Record<string, unknown>,
  path: string,
  ctx: ParseContext | undefined,
  out: Record<string, unknown>,
): void {
  for (const [key, schema] of Object.entries(fields)) {
    const raw = value[key];
    const where = path === "" ? key : `${path}.${key}`;
    if (raw === undefined || (raw === null && schema.mode === "optional")) {
      if (schema.mode === "optional") continue;
      if (schema.mode === "defaulted" && schema.fallback) {
        out[key] = schema.fallback();
        continue;
      }
      fail(where, "missing");
    }
    ctx?.cover?.add(`${name}.${key}`);
    out[key] = schema.parse(raw, where, ctx);
  }
}

function fieldKeys(name: string, fields: Fields, into: Set<string>, visited: Set<unknown>): void {
  for (const [key, schema] of Object.entries(fields)) {
    into.add(`${name}.${key}`);
    schema.keys(into, visited);
  }
}

/** An object with the given fields, in this order. Unknown keys are dropped. */
export function object<const F extends Fields>(name: string, fields: F): Schema<ObjectOut<F>, ObjectIn<F>> {
  return {
    parse(value, path = "", ctx) {
      if (!isObject(value)) fail(path, "expected an object");
      const out: Record<string, unknown> = {};
      parseFields(name, fields, value, path, ctx, out);
      return out as ObjectOut<F>;
    },
    keys(into, visited = new Set()) {
      if (visited.has(fields)) return;
      visited.add(fields);
      fieldKeys(name, fields, into, visited);
    },
  };
}

type KeyedOut<K extends Fields> = { [P in keyof K]: { [Q in P]: Infer<K[P]> } }[keyof K];
type KeyedIn<K extends Fields> = { [P in keyof K]: { [Q in P]: InferInput<K[P]> } }[keyof K];

/**
 * A Rust enum as serde writes it by default: a bare string for a variant
 * without data (`"always"`), and a one-key object for one with data
 * (`{ "not": … }`).
 */
export function variants<const U extends readonly string[], const K extends Fields>(
  name: string,
  units: U,
  keyed: K,
): Schema<U[number] | KeyedOut<K>, U[number] | KeyedIn<K>> {
  return {
    parse(value, path = "", ctx) {
      if (typeof value === "string") {
        if (!units.includes(value)) fail(path, `unknown variant ${JSON.stringify(value)}`);
        ctx?.cover?.add(`${name}:${value}`);
        return value;
      }
      const keys = isObject(value) ? Object.keys(value) : [];
      const key = keys[0];
      if (keys.length !== 1 || key === undefined || !Object.hasOwn(keyed, key)) {
        fail(path, `expected one of ${[...units, ...Object.keys(keyed)].join(", ")}`);
      }
      ctx?.cover?.add(`${name}:${key}`);
      const inner = keyed[key]!.parse((value as Record<string, unknown>)[key], `${path}.${key}`, ctx);
      return { [key]: inner } as KeyedOut<K>;
    },
    keys(into, visited = new Set()) {
      if (visited.has(keyed)) return;
      visited.add(keyed);
      for (const unit of units) into.add(`${name}:${unit}`);
      for (const [key, schema] of Object.entries(keyed)) {
        into.add(`${name}:${key}`);
        schema.keys(into, visited);
      }
    },
  };
}

type TaggedOut<T extends string, V extends Record<string, Fields>> = {
  [P in keyof V]: Simplify<{ [Q in T]: P } & ObjectOut<V[P]>>;
}[keyof V];
type TaggedIn<T extends string, V extends Record<string, Fields>> = {
  [P in keyof V]: Simplify<{ [Q in T]: P } & ObjectIn<V[P]>>;
}[keyof V];

/**
 * A Rust enum with `#[serde(tag = "…")]`: an object whose `tag` field names
 * the variant, with the variant's fields beside it.
 */
export function tagged<const T extends string, const V extends Record<string, Fields>>(
  name: string,
  tag: T,
  variantFields: V,
): Schema<TaggedOut<T, V>, TaggedIn<T, V>> {
  return {
    parse(value, path = "", ctx) {
      if (!isObject(value)) fail(path, "expected an object");
      const which = value[tag];
      if (typeof which !== "string" || !Object.hasOwn(variantFields, which)) {
        fail(`${path}.${tag}`, `expected one of ${Object.keys(variantFields).join(", ")}`);
      }
      ctx?.cover?.add(`${name}:${which}`);
      const out: Record<string, unknown> = { [tag]: which };
      parseFields(`${name}:${which}`, variantFields[which]!, value, path, ctx, out);
      return out as TaggedOut<T, V>;
    },
    keys(into, visited = new Set()) {
      if (visited.has(variantFields)) return;
      visited.add(variantFields);
      for (const [which, fields] of Object.entries(variantFields)) {
        into.add(`${name}:${which}`);
        fieldKeys(`${name}:${which}`, fields, into, visited);
      }
    },
  };
}

/** A schema defined later, for types that contain themselves. */
export function lazy<Out, In = Out>(make: () => Schema<Out, In>): Schema<Out, In> {
  let made: Schema<Out, In> | undefined;
  const get = () => (made ??= make());
  return {
    parse: (value, path, ctx) => get().parse(value, path, ctx),
    keys: (into, visited) => get().keys(into, visited),
  };
}
