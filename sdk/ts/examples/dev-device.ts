// A stand-in for a Killjoy device, for trying the other examples against a
// local relay. It creates a throwaway account, publishes some usage for
// today, and admits every pairing code typed into it.
//
//   node examples/dev-device.ts http://127.0.0.1:8794 [signup-token]
//
// Then, for each example, paste the code it prints followed by what to
// grant: nothing (reads the summary), `detail`, or `agent` (may also add
// blocks retirable within a day).
//
// A real device also enforces rules and shows proposals. This one does not.

import { createInterface } from "node:readline/promises";
import { TestDevice } from "../src/testing.ts";
import { dayOf } from "./today.ts";

if (import.meta.main) {
  const [relay = "http://127.0.0.1:8794", signupToken = "test"] = process.argv.slice(2);
  const device = await TestDevice.createAccount({ relay, signupToken, name: "dev device" });
  const day = dayOf(Date.now());
  for (const [category, seconds] of [
    ["video", 5400],
    ["social", 1500],
    ["work", 9000],
  ] as const) {
    await device.publish(device.streamId("summary"), "core/total", { day, category, seconds }, { slot: `total/${day}/c/${category}` });
  }
  console.log(`Account ${device.account} on ${relay}. Type: <pairing code> [detail|agent]`);
  const input = createInterface({ input: process.stdin });
  for await (const line of input) {
    const [code, preset] = line.trim().split(/\s+/);
    if (!code) continue;
    try {
      const admitted = await device.admit(
        code.replaceAll("-", ""),
        preset === "agent"
          ? { read: ["summary", "rules"], append: ["rules"], rules: { add_block: { max_retire_ms: 24 * 3_600_000 } } }
          : { read: preset === "detail" ? ["summary", "detail"] : ["summary"] },
      );
      console.log(`Admitted ${admitted.kind} "${admitted.name}" as ${admitted.client}.`);
    } catch (error) {
      console.log(`Could not admit: ${error instanceof Error ? error.message : error}`);
    }
    for (const event of await device.events()) {
      if (event.body.type.startsWith("app.") || event.body.type === "core/proposal") {
        console.log(`  ${event.sender} wrote ${event.body.type}: ${JSON.stringify(event.body.data)}`);
      }
    }
  }
}
