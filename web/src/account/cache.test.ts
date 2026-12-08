import { describe, expect, it } from 'vitest';
import type { KilljoyEvent } from '@killjoy/client';
import { EventCache, type CacheStorage } from './cache';

class TestStorage implements CacheStorage {
  readonly values = new Map<string, string>();
  failOnKey: string | null = null;

  async get(key: string): Promise<string | undefined> {
    if (this.failOnKey === key) throw new Error('decrypt failed');
    return this.values.get(key);
  }
  async set(key: string, value: string): Promise<void> {
    this.values.set(key, value);
  }
  async remove(key: string): Promise<void> {
    this.values.delete(key);
  }
  async keys(prefix = ''): Promise<string[]> {
    return [...this.values.keys()].filter((k) => k.startsWith(prefix)).sort();
  }
}

const SCOPE = {
  account: 'a_aaaaaaaaaaaaaaaaaaaaaaaaaa',
  client: 'c_webappaaaaaaaaaaaaaaaaaaaa',
  streams: ['s_detailaaaaaaaaaaaaaaaaaaaa', 's_rulesaaaaaaaaaaaaaaaaaaaaa', 's_stateaaaaaaaaaaaaaaaaaaaaa'],
};

function ev(seq: number, extra: Partial<KilljoyEvent> = {}): KilljoyEvent {
  return {
    id: `01EV${String(seq).padStart(22, '0')}`,
    stream: 's_rulesaaaaaaaaaaaaaaaaaaaaa',
    streamClass: 'rules',
    sender: 'c_deviceaaaaaaaaaaaaaaaaaaaa',
    senderKind: 'device',
    senderPerson: 'p_aaaaaaaaaaaaaaaaaaaaaaaaaa',
    seq,
    received: 1_796_600_000_000 + seq * 1000,
    type: 'core/rule',
    time: 1_796_600_000_000 + seq * 1000,
    data: { id: `r_${seq}` },
    ...extra,
  };
}

describe('EventCache', () => {
  it('round-trips chunked immutable events and deduplicates slotted events', async () => {
    const storage = new TestStorage();
    // Small chunk size (2) to test chunk rollover.
    const cache = new EventCache(storage, 2);
    await cache.reset(SCOPE);
    await cache.append(
      [
        ev(1),
        ev(2, { stream: 's_stateaaaaaaaaaaaaaaaaaaaaa', streamClass: 'state', type: 'core/heartbeat', slot: 'hb' }),
        ev(3),
        ev(4),
      ],
      4,
    );
    await cache.append(
      [
        ev(5, { stream: 's_stateaaaaaaaaaaaaaaaaaaaaa', streamClass: 'state', type: 'core/heartbeat', slot: 'hb' }),
        ev(6),
      ],
      6,
    );

    const reopened = new EventCache(storage, 2);
    const loaded = await reopened.load(SCOPE);
    expect(loaded).not.toBeNull();
    expect(loaded!.cursor).toBe(6);
    // Slotted event 2 was superseded by 5; immutable events 1, 3, 4, 6 are all kept in order.
    expect(loaded!.events.map((e) => e.seq)).toEqual([1, 3, 4, 5, 6]);
    // Two chunks (chunk/0 has [1, 3], chunk/1 has [4, 6]) plus slots and meta.
    expect(await storage.keys('killjoy/cache/')).toEqual([
      'killjoy/cache/v1/chunk/0',
      'killjoy/cache/v1/chunk/1',
      'killjoy/cache/v1/meta',
      'killjoy/cache/v1/slots',
    ]);
  });

  it('falls back to a full fetch and wipes keys on corrupt or old-format cache', async () => {
    const storage = new TestStorage();
    // Old format key with no v1 meta.
    await storage.set('killjoy/cache/v0/events', 'old');
    const cache = new EventCache(storage);
    expect(await cache.load(SCOPE)).toBeNull();
    expect(await storage.keys('killjoy/cache/')).toEqual([]);

    // Corrupt meta JSON.
    await storage.set('killjoy/cache/v1/meta', '{not json');
    expect(await cache.load(SCOPE)).toBeNull();
    expect(await storage.keys('killjoy/cache/')).toEqual([]);

    // Wrong version in meta.
    await storage.set('killjoy/cache/v1/meta', JSON.stringify({ v: 99, ...SCOPE, cursor: 5, chunkCount: 0 }));
    expect(await cache.load(SCOPE)).toBeNull();
    expect(await storage.keys('killjoy/cache/')).toEqual([]);

    // Corrupt chunk decryption error.
    await cache.reset(SCOPE);
    await cache.append([ev(1)], 1);
    storage.failOnKey = 'killjoy/cache/v1/chunk/0';
    expect(await new EventCache(storage).load(SCOPE)).toBeNull();
    storage.failOnKey = null;
    expect(await storage.keys('killjoy/cache/')).toEqual([]);
  });

  it('invalidates the cache when readable streams change', async () => {
    const storage = new TestStorage();
    const cache = new EventCache(storage);
    await cache.reset(SCOPE);
    await cache.append([ev(1), ev(2)], 2);

    // Grant widened with a new device's detail stream.
    const wider = { ...SCOPE, streams: [...SCOPE.streams, 's_detailbbbbbbbbbbbbbbbbbbbb'] };
    expect(await new EventCache(storage).load(wider)).toBeNull();
    expect(await storage.keys('killjoy/cache/')).toEqual([]);
  });

  it('drops every cached entry on clear without touching identity keys', async () => {
    const storage = new TestStorage();
    await storage.set('killjoy/identity', 'keep-me');
    const cache = new EventCache(storage);
    await cache.reset(SCOPE);
    await cache.append([ev(1), ev(2)], 2);
    await cache.clear();
    expect(await storage.keys('killjoy/cache/')).toEqual([]);
    expect(await storage.get('killjoy/identity')).toBe('keep-me');
  });
});
