// An app that adds its own events: a workout tracker logging each finished
// workout.
//
//   KILLJOY_RELAY=https://relay.example node examples/workout-logger.ts 35 run
//
// The first run prints a pairing code and waits to be admitted. Any grant
// will do: every app gets a stream of its own to write to, and needs to read
// nothing.
//
// The events are useful because a rule can count them. `earnItRule` below is
// a block the person could add on a device: video is blocked after half an
// hour a day, unless at least 30 workout minutes were logged today, which
// lifts the block for an hour.

import { type KilljoyClient, type Published, type RuleInput } from "../src/index.ts";
import { connect } from "./connect.ts";

export const WORKOUT_FINISHED = "app.workout/finished";

export interface Workout {
  minutes: number;
  /** `run`, `ride`, `swim`, … */
  kind: string;
}

export function logWorkout(client: KilljoyClient, workout: Workout): Promise<Published> {
  return client.publish(WORKOUT_FINISHED, workout);
}

/**
 * A rule that uses the events as an "earn it" source. `from` restricts it to
 * events signed by this app, so no other client can earn the time.
 */
export function earnItRule(person: string, id: string, from: string): RuleInput {
  return {
    id,
    kind: "block",
    owner: person,
    subject: person,
    name: "Video after a workout",
    target: { any: [{ category: "video" }] },
    when: { aggregate: { source: "target_seconds", window: "day", cmp: "over", value: 30 * 60 } },
    unless: {
      when: {
        aggregate: {
          source: { events: { type: WORKOUT_FINISHED, from, field: "minutes" } },
          window: "day",
          cmp: "at_least",
          value: 30,
        },
      },
      grants_ms: 60 * 60_000,
    },
    action: [{ do: "block" }],
  };
}

if (import.meta.main) {
  const [minutes, kind = "workout"] = process.argv.slice(2);
  if (!minutes || !Number.isFinite(Number(minutes))) {
    console.error("usage: node examples/workout-logger.ts <minutes> [kind]");
    process.exit(2);
  }
  const client = await connect({ name: "Workout log", kind: "app" });
  const published = await logWorkout(client, { minutes: Number(minutes), kind });
  console.log(`Logged ${minutes} minutes of ${kind} as event ${published.id}.`);
}
