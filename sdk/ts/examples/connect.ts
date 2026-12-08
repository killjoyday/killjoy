// Shared by the examples: open the client kept in a file, and join an
// account the first time. In your own project, import from "@killjoy/client"
// and "@killjoy/client/file" instead of "../src/…".

import { KilljoyClient } from "../src/index.ts";
import { FileStorage } from "../src/storage-file.ts";

export interface ConnectOptions {
  /** Shown to the person on the device that admits this client. */
  name: string;
  kind: "app" | "agent";
  /** Where the client's keys are kept. Anyone who can read this file can act as the client. */
  file?: string;
  /** The relay's base URL. Only needed the first time. */
  relay?: string | undefined;
}

export async function connect(options: ConnectOptions): Promise<KilljoyClient> {
  const file = options.file ?? process.env.KILLJOY_CLIENT_FILE ?? `./${options.name.toLowerCase().replaceAll(/[^a-z0-9]+/g, "-")}.killjoy.json`;
  const client = await KilljoyClient.open({ storage: new FileStorage(file) });
  if (client.state === "joined") return client;

  let pairing = client.pendingPairing();
  if (!pairing || pairing.expiresAt < Date.now()) {
    const relay = options.relay ?? process.env.KILLJOY_RELAY;
    if (!relay) throw new Error("set KILLJOY_RELAY to the relay's URL to join an account");
    pairing = await client.startPairing({ relay, name: options.name, kind: options.kind });
  }
  console.log(`Pairing code: ${pairing.formatted}`);
  console.log("Enter it on one of your devices and choose what this client may do.");
  const access = await client.waitForAdmission();
  console.log(`Joined.\n${access.describe()}\n`);
  return client;
}
