// @killjoy/client: connect an app or an agent to a Killjoy account.
//
// `KilljoyClient` is the whole high-level API. The protocol layer underneath
// (keys, grants, sealing, the relay endpoints) is exported too, for tools
// that need it; `@killjoy/client/protocol` has it without the client.

export * from "./cache.ts";
export * from "./client.ts";
export * from "./protocol.ts";
export * from "./relay.ts";
export { MemoryStorage, type Storage } from "./storage.ts";
export { IndexedDbStorage } from "./storage-indexeddb.ts";
export { SealedIndexedDbStorage } from "./storage-sealed.ts";

/** The name this package is published under. A placeholder until one is chosen. */
export const PACKAGE_NAME = "@killjoy/client";
