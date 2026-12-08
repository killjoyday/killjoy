// Re-export the shared sealed event cache from @killjoy/client so the web app
// and the hosted connector use one implementation.
export {
  EventCache,
  buildCoreSetup,
  persistVerifiedBatch,
  readableStreamIds,
  syncAccountCore,
  verifiedCoreEvent,
  type CacheScope,
  type CacheStorage,
  type CachedHistory,
  type CoreAccount,
  type GrantOrderDispute,
  type IngestResult,
} from '@killjoy/client';
