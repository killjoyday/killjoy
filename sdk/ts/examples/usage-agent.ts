// An agent that watches usage summaries and suggests a limit.
//
//   KILLJOY_RELAY=https://relay.example node examples/usage-agent.ts [limit-minutes]
//
// It follows the `summary` stream. When a category passes the limit on some
// day, it acts once for that category:
//
// - If its grant lets it add blocks (`rules.add_block`, plus append on the
//   rules stream), it adds a daily limit itself, retirable within its cap.
// - Otherwise it files a `core/proposal`, which a device shows the person
//   to confirm or dismiss.
//
// Either way the person stays in charge: a proposal does nothing until they
// confirm it, and a block the agent adds can be retired on the terms the
// grant allows.

import { type KilljoyClient, type KilljoyEvent, type NewBlock, NotAllowedError, isEvent } from "../src/index.ts";
import { connect } from "./connect.ts";

export interface AgentAction {
  category: string;
  day: string;
  seconds: number;
  /** `added`: the agent added a block. `proposed`: it filed a proposal. */
  did: "added" | "proposed";
  event: string;
}

export function dailyLimit(category: string, limitSeconds: number, retireDelayMs: number): NewBlock {
  return {
    name: `Daily limit: ${category}`,
    target: { any: [{ category }] },
    when: { aggregate: { source: "target_seconds", window: "day", cmp: "over", value: limitSeconds } },
    action: [{ do: "wait", seconds: 30 }, { do: "block" }],
    retire: { delay_ms: retireDelayMs },
  };
}

/**
 * Watches until `signal` aborts, calling `onAction` each time it acts.
 * `after` resumes from an earlier run; keep `event.seq` somewhere to use it.
 */
export async function watch(
  client: KilljoyClient,
  options: { limitSeconds: number; after?: number; signal?: AbortSignal; onAction?: (action: AgentAction) => void },
): Promise<void> {
  // The newest total from each device, and what has been acted on already.
  const totals = new Map<string, number>();
  const handled = new Set<string>();
  const cap = client.access().rules.addBlock;

  const consider = async (event: KilljoyEvent): Promise<void> => {
    if (!isEvent(event, "core/total") || event.senderKind !== "device") return;
    const { day, category, seconds } = event.data;
    if (category === undefined) return;
    totals.set(`${day}/${category}/${event.sender}`, seconds);
    let sum = 0;
    for (const [key, value] of totals) if (key.startsWith(`${day}/${category}/`)) sum += value;
    if (sum <= options.limitSeconds || handled.has(`${day}/${category}`)) return;
    handled.add(`${day}/${category}`);

    const reason = `${category} reached ${Math.round(sum / 60)} minutes on ${day}, over the ${Math.round(options.limitSeconds / 60)} you asked me to watch for.`;
    // Ask for the shortest commitment that still means something: a day, or
    // less if the grant's cap is lower.
    const delay = Math.min(cap?.maxRetireMs ?? Infinity, 24 * 3_600_000);
    const block = dailyLimit(category, options.limitSeconds, delay);
    if (cap) {
      try {
        const added = await client.addBlock(block);
        options.onAction?.({ category, day, seconds: sum, did: "added", event: added.event.id });
        return;
      } catch (error) {
        // The grant turned out not to allow it (say, no append on the rules
        // stream). Fall back to asking.
        if (!(error instanceof NotAllowedError)) throw error;
      }
    }
    const proposed = await client.propose({ add: { kind: "block", ...block }, reason });
    options.onAction?.({ category, day, seconds: sum, did: "proposed", event: proposed.id });
  };

  const live = client.live({
    streams: ["summary"],
    ...(options.after === undefined ? {} : { after: options.after }),
    ...(options.signal ? { signal: options.signal } : {}),
  });
  for await (const event of live) await consider(event);
}

if (import.meta.main) {
  const limitMinutes = Number(process.argv[2] ?? 120);
  const client = await connect({ name: "Usage agent", kind: "agent" });
  console.log(`Watching for any category over ${limitMinutes} minutes a day.`);
  await watch(client, {
    limitSeconds: limitMinutes * 60,
    onAction: (action) => console.log(`${action.day} ${action.category}: ${action.did} (${action.event})`),
  });
}
