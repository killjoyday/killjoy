// Storage in one JSON file, for Node, Bun and Deno. This is the only module
// of the SDK that uses Node APIs; import it as `@killjoy/client/file`.
//
// The file holds the client's private keys. It is created readable by its
// owner only (mode 0600) and replaced atomically, so a crash never leaves
// half a file. Keep it out of version control and backups you don't trust.

import { chmod, mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import { KilljoyError } from "./errors.ts";
import type { Storage } from "./storage.ts";

export class FileStorage implements Storage {
  readonly path: string;
  #values: Map<string, string> | undefined;
  /** Writes run one after another, so two never race for the temporary file. */
  #queue: Promise<void> = Promise.resolve();

  constructor(path: string) {
    this.path = path;
  }

  async #load(): Promise<Map<string, string>> {
    if (this.#values) return this.#values;
    let text: string;
    try {
      text = await readFile(this.path, "utf8");
    } catch (error) {
      if ((error as { code?: string }).code === "ENOENT") return (this.#values = new Map());
      throw error;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch {
      // Refuse to carry on: writing would replace a file that may hold an identity.
      throw new KilljoyError("malformed", `${this.path} is not a Killjoy client file (not JSON)`);
    }
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      throw new KilljoyError("malformed", `${this.path} is not a Killjoy client file`);
    }
    const values = new Map<string, string>();
    for (const [key, value] of Object.entries(parsed)) {
      if (typeof value === "string") values.set(key, value);
    }
    return (this.#values = values);
  }

  #write(change: (values: Map<string, string>) => void): Promise<void> {
    const run = this.#queue.then(async () => {
      const values = await this.#load();
      change(values);
      await mkdir(dirname(this.path), { recursive: true });
      const temporary = `${this.path}.${process.pid}.tmp`;
      await writeFile(temporary, JSON.stringify(Object.fromEntries(values), null, 2) + "\n", { mode: 0o600 });
      // The mode above is ignored if the temporary file was left by a crash.
      await chmod(temporary, 0o600);
      await rename(temporary, this.path);
    });
    this.#queue = run.catch(() => undefined);
    return run;
  }

  async get(key: string): Promise<string | undefined> {
    await this.#queue;
    return (await this.#load()).get(key);
  }

  set(key: string, value: string): Promise<void> {
    return this.#write((values) => values.set(key, value));
  }

  remove(key: string): Promise<void> {
    return this.#write((values) => values.delete(key));
  }
}
