// The sample account the app directories' reviewers use (docs/plugins.md,
// "Reviewer account"): two devices of one person, two daily limits, and a
// week of the same day's use on both devices, ending yesterday. The review
// cases in plugins/killjoy-openai/plugin.json assume exactly this.
//
// `review-seed.ts` writes it for the live review sign-in, and
// `test/review-data.test.ts` checks the connector's answers against it.

import { TestDevice, type TestDeviceOptions } from "../../sdk/ts/src/testing.ts";
import { MODEL_VERSION, Rule, validateRule } from "../../sdk/ts/src/model.ts";
import { newRuleId } from "../../sdk/ts/src/ids.ts";
import { b64, concat, sha256, utf8 } from "../../sdk/ts/src/encoding.ts";

/** The zone the sample days are laid out in. */
export const REVIEW_ZONE = "America/Los_Angeles";
export const REVIEW_DAYS = 7;
const DAY_MS = 86_400_000;
const HOUR_MS = 3_600_000;

interface Use {
  /** Local start, `HH:MM`. */
  at: string;
  minutes: number;
  app: string;
  domain?: string;
  service: string;
  category: string;
}

const instagram = { app: "com.instagram.android", service: "instagram", category: "social" };
const firefox = "firefox";

/** One day on the phone, the same every day. */
export const PIXEL_DAY: readonly Use[] = [
  { at: "07:30", minutes: 15, ...instagram },
  { at: "08:00", minutes: 20, app: "com.reddit.frontpage", service: "reddit", category: "social/forums" },
  { at: "12:30", minutes: 15, ...instagram },
  { at: "12:50", minutes: 15, app: "com.whatsapp", service: "whatsapp", category: "social/messaging" },
  { at: "18:00", minutes: 15, app: "com.chess", service: "chess_com", category: "games" },
  { at: "20:00", minutes: 40, app: "com.google.android.youtube", service: "youtube", category: "video" },
  { at: "22:00", minutes: 25, app: "com.amazon.kindle", service: "kindle", category: "reading" },
];

/** One day on the laptop, in Firefox with the browser extension. */
export const LAPTOP_DAY: readonly Use[] = [
  { at: "09:00", minutes: 120, app: firefox, domain: "github.com", service: "github", category: "work/development" },
  { at: "13:30", minutes: 15, app: firefox, domain: "reddit.com", service: "reddit", category: "social/forums" },
  { at: "19:00", minutes: 20, app: firefox, domain: "youtube.com", service: "youtube", category: "video" },
  { at: "21:00", minutes: 10, app: firefox, domain: "lichess.org", service: "lichess", category: "games" },
];

/** The two rules, made on the phone: a daily hour of YouTube and half an hour of Instagram. */
export const REVIEW_RULES = [
  { service: "youtube", seconds: 3600 },
  { service: "instagram", seconds: 1800 },
] as const;

export interface ReviewAccount {
  pixel: TestDevice;
  laptop: TestDevice;
  rules: string[];
  /** The local days written, oldest first, `YYYY-MM-DD`. */
  days: string[];
}

/**
 * Makes a new account on `options.relay` (with a signup token or ticket),
 * with both devices, both rules and the week's use.
 */
export async function writeReviewAccount(
  options: Pick<TestDeviceOptions, "relay" | "signupToken" | "signupTicket" | "fetch">,
  now = Date.now(),
): Promise<ReviewAccount> {
  const pixel = await TestDevice.createAccount({ ...options, name: "Pixel" });
  const laptop = await pixel.addDevice("Laptop");
  await pixel.publishOwnName();
  await laptop.publishOwnName();

  const rules: string[] = [];
  const logged: Array<{ id: string; received: number }> = [];
  for (const { service, seconds } of REVIEW_RULES) {
    const rule = Rule.parse(
      {
        id: newRuleId(),
        kind: "block",
        owner: pixel.person,
        subject: pixel.person,
        name: "Daily limit",
        target: { any: [{ service }] },
        when: { aggregate: { source: "target_seconds", window: "day", scope: "shared", cmp: "over", value: seconds } },
        action: [{ do: "block", close: true }],
        retire: { delay_ms: DAY_MS },
      },
      "rule",
    );
    validateRule(rule);
    const published = await pixel.publish(pixel.streamId("rules"), "core/rule", rule);
    rules.push(rule.id);
    logged.push({ id: published.id, received: published.received });
  }

  const days: string[] = [];
  for (let back = REVIEW_DAYS; back >= 1; back--) {
    const day = localDate(REVIEW_ZONE, now - back * DAY_MS);
    days.push(day);
    await writeDay(pixel, day, PIXEL_DAY);
    await writeDay(laptop, day, LAPTOP_DAY);
  }

  await heartbeat(pixel, "android", logged);
  await heartbeat(laptop, "linux", []);
  return { pixel, laptop, rules, days };
}

/** Publishes a day's use on `device`: detail intervals in front and active (an hour at most each, as a device sends them) and the day's totals. */
async function writeDay(device: TestDevice, day: string, uses: readonly Use[]): Promise<void> {
  const totals = new Map<string, number>();
  let last = 0;
  for (const use of uses) {
    const [hh, mm] = use.at.split(":").map(Number) as [number, number];
    let start = zonedTime(REVIEW_ZONE, day, hh, mm);
    let left = use.minutes * 60_000;
    while (left > 0) {
      const duration_ms = Math.min(left, HOUR_MS);
      await device.publish(
        device.streamId("detail"),
        "core/foreground",
        {
          duration_ms,
          app: use.app,
          ...(use.domain ? { domain: use.domain } : {}),
          service: use.service,
          category: use.category,
        },
        { time: start },
      );
      // The person was there throughout, as a device's presence says.
      await device.publish(device.streamId("detail"), "core/presence", { duration_ms, state: "active" }, { time: start });
      start += duration_ms;
      left -= duration_ms;
    }
    last = start;
    for (const key of [`category/${use.category}`, `service/${use.service}`]) {
      totals.set(key, (totals.get(key) ?? 0) + use.minutes * 60);
    }
  }
  for (const [key, seconds] of totals) {
    const [kind, label] = key.split(/\/(.*)/s) as [string, string];
    await device.publish(
      device.streamId("summary"),
      "core/total",
      { day, [kind]: label, seconds },
      { slot: `total/${day}/${key}`, time: last },
    );
  }
}

/** A heartbeat naming the platform and the rules log over `logged` (`docs/protocol.md`, "Rules log"). */
async function heartbeat(device: TestDevice, platform: string, logged: ReadonlyArray<{ id: string; received: number }>) {
  let hash: Uint8Array = new Uint8Array(32);
  for (const { id, received } of logged) {
    hash = sha256(concat(utf8("killjoy/rules-log/v1\n"), hash, utf8(`${id}\n${received}`)));
  }
  await device.publish(
    device.streamId("state"),
    "core/heartbeat",
    { version: MODEL_VERSION, clock: Date.now(), platform, rules: { count: logged.length, hash: b64(hash) } },
    { slot: "heartbeat" },
  );
}

function zoneParts(zone: string, time: number): Record<string, number> {
  const parts = new Intl.DateTimeFormat("en-US", {
    timeZone: zone,
    hourCycle: "h23",
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  }).formatToParts(new Date(time));
  return Object.fromEntries(parts.filter((p) => p.type !== "literal").map((p) => [p.type, Number(p.value)]));
}

/** The local calendar date of `time` in `zone`, `YYYY-MM-DD`. */
export function localDate(zone: string, time: number): string {
  const p = zoneParts(zone, time);
  const pad = (n: number | undefined) => String(n).padStart(2, "0");
  return `${p.year}-${pad(p.month)}-${pad(p.day)}`;
}

/** The moment it is `hh:mm` on `day` in `zone`. */
export function zonedTime(zone: string, day: string, hh: number, mm: number): number {
  const [y, m, d] = day.split("-").map(Number) as [number, number, number];
  const wall = Date.UTC(y, m - 1, d, hh, mm);
  const offset = (t: number) => {
    const p = zoneParts(zone, t);
    return Date.UTC(p.year!, p.month! - 1, p.day!, p.hour!, p.minute!, p.second!) - t;
  };
  const first = wall - offset(wall);
  return wall - offset(first);
}
