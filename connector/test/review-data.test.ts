import { describe, expect, it } from "vitest";
import { LAPTOP_DAY, PIXEL_DAY, REVIEW_DAYS, REVIEW_RULES, REVIEW_ZONE, writeReviewAccount, zonedTime } from "../scripts/review-data.ts";
import { RELAY_URL, connectByPairing } from "./helpers.ts";

describe("review sample data", () => {
  it("gives the connector what the directory review cases assume", async () => {
    const account = await writeReviewAccount({ relay: RELAY_URL, signupToken: "test" });
    const app = await connectByPairing(
      account.pixel,
      {
        read: ["summary", "rules", "state", "detail"],
        append: ["rules"],
        rules: { add_block: { max_retire_ms: 86_400_000 } },
      },
      { appName: "Claude", zone: REVIEW_ZONE },
    );

    // Both devices by name, beside the app itself.
    const devices = await app.callTool("list_devices");
    const names = (devices.data.devices as Array<{ name: string; kind: string }>)
      .filter((d) => d.kind === "device")
      .map((d) => d.name)
      .sort();
    expect(names).toEqual(["Laptop", "Pixel"]);

    // The week: the same day seven times on each device, counted once.
    const from = zonedTime(REVIEW_ZONE, account.days[0]!, 0, 0);
    const to = zonedTime(REVIEW_ZONE, account.days.at(-1)!, 23, 59);
    const seconds = (uses: ReadonlyArray<{ minutes: number }>) => REVIEW_DAYS * 60 * uses.reduce((sum, u) => sum + u.minutes, 0);
    const byDevice = await app.callTool("usage_summary", { from, to, group_by: "device" });
    expect(byDevice.data.total_seconds).toBe(seconds(PIXEL_DAY) + seconds(LAPTOP_DAY));
    expect(Object.fromEntries(byDevice.data.groups.map((g: { name: string; seconds: number }) => [g.name, g.seconds]))).toEqual({
      Pixel: seconds(PIXEL_DAY),
      Laptop: seconds(LAPTOP_DAY),
    });
    const active = await app.callTool("usage_summary", { from, to, active: true });
    expect(active.data.total_seconds).toBe(byDevice.data.total_seconds);
    const byService = await app.callTool("usage_summary", { from, to, group_by: "service" });
    const service = Object.fromEntries(byService.data.groups.map((g: { key: string; seconds: number }) => [g.key, g.seconds]));
    // An hour of YouTube a day across both devices, right at its limit, and Instagram at its half hour.
    expect(service.youtube).toBe(REVIEW_DAYS * 3600);
    expect(service.instagram).toBe(REVIEW_DAYS * 1800);

    // Both limits, neither in force today, and YouTube open.
    const rules = await app.callTool("list_rules");
    const listed = rules.data.rules as Array<{ rule: { target: unknown; when: unknown }; in_force: boolean }>;
    expect(listed).toHaveLength(REVIEW_RULES.length);
    for (const { service, seconds: limit } of REVIEW_RULES) {
      const found = listed.find((r) => JSON.stringify(r.rule.target) === JSON.stringify({ any: [{ service }] }));
      expect(found?.in_force).toBe(false);
      expect(JSON.stringify(found?.rule.when)).toContain(`"value":${limit}`);
    }
    const youtube = await app.callTool("decide", { app: "com.google.android.youtube" });
    expect(youtube.data.allowed).toBe(true);
    // Writing a week of events for two devices takes about 25 seconds.
  }, 90_000);
});
