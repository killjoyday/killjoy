// Where a client keeps what it must not lose: its identity and what it
// learned when it was admitted. The interface is deliberately tiny so an
// application can back it with whatever its platform offers (a keychain, an
// encrypted preferences store, a database row).
//
// What is stored is secret. Whoever reads it can act as this client: read
// every stream its grant allows and write as it. See "Storing the identity"
// in docs/sdk.md.

export interface Storage {
  /** The value stored under `key`, or `undefined`. */
  get(key: string): Promise<string | undefined>;
  set(key: string, value: string): Promise<void>;
  remove(key: string): Promise<void>;
}

/** Keeps everything in memory. The client is a new one after every restart. */
export class MemoryStorage implements Storage {
  readonly #values = new Map<string, string>();

  async get(key: string): Promise<string | undefined> {
    return this.#values.get(key);
  }

  async set(key: string, value: string): Promise<void> {
    this.#values.set(key, value);
  }

  async remove(key: string): Promise<void> {
    this.#values.delete(key);
  }
}
