// A read-only script: today's screen time by category, across devices.
//
//   KILLJOY_RELAY=https://relay.example node examples/today.ts
//
// It needs a grant that reads the `summary` stream, which is all most
// clients need: devices publish one `core/total` per day and category
// there, and replace it as the day goes on.

import { type KilljoyClient } from "../src/index.ts";
import { connect } from "./connect.ts";

/** The day a moment belongs to: `YYYY-MM-DD`, where a day starts at 04:00 local time. */
export function dayOf(time: number): string {
  const shifted = new Date(time - 4 * 3_600_000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${shifted.getFullYear()}-${pad(shifted.getMonth() + 1)}-${pad(shifted.getDate())}`;
}

/** Seconds per category on `day`, summed over the account's devices. */
export async function usageByCategory(client: KilljoyClient, day: string): Promise<Map<string, number>> {
  // One total per device and category; the newest read wins.
  const latest = new Map<string, { category: string; seconds: number }>();
  for await (const event of client.events({ streams: ["summary"], types: ["core/total"] })) {
    const { category, seconds } = event.data;
    // Totals by service are published too; this script reports categories.
    if (event.data.day !== day || category === undefined) continue;
    // Only devices measure usage. Anything else in this stream is ignored.
    if (event.senderKind !== "device") continue;
    latest.set(`${event.sender}/${category}`, { category, seconds });
  }
  const totals = new Map<string, number>();
  for (const { category, seconds } of latest.values()) totals.set(category, (totals.get(category) ?? 0) + seconds);
  return new Map([...totals].sort((a, b) => b[1] - a[1]));
}

export function formatDuration(seconds: number): string {
  const minutes = Math.round(seconds / 60);
  return minutes >= 60 ? `${Math.floor(minutes / 60)}h ${String(minutes % 60).padStart(2, "0")}m` : `${minutes}m`;
}

if (import.meta.main) {
  const client = await connect({ name: "Today", kind: "app" });
  const day = dayOf(Date.now());
  const totals = await usageByCategory(client, day);
  console.log(`Screen time on ${day}`);
  if (totals.size === 0) console.log("  nothing recorded yet");
  for (const [category, seconds] of totals) console.log(`  ${category.padEnd(16)} ${formatDuration(seconds)}`);
}
