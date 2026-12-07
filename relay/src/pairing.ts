// The pairing mailbox: one Durable Object per pairing id, holding at most one
// request box and one response box for 10 minutes. It is unauthenticated by
// design (the boxes are encrypted under a key derived from the pairing
// secret), so it stores little and does nothing else.

import { DurableObject } from "cloudflare:workers";

export const PAIRING_TTL_MS = 10 * 60 * 1000;
/** Largest box, decoded. A response box holds a grant, the roots and the account secret. */
export const MAX_BOX_BYTES = 4 * 1024;
/** Nonce (12) + Poly1305 tag (16): the smallest possible box. */
export const MIN_BOX_BYTES = 28;

export type Side = "request" | "response";

export type PutResult = "stored" | "unchanged" | "conflict";

export class Pairing extends DurableObject<Env> {
  private kv = this.ctx.storage.kv;

  /** The box on one side, or null if it hasn't been written or the mailbox expired. */
  get(side: Side): string | null {
    if (this.expired()) return null;
    return this.kv.get<string>(side) ?? null;
  }

  /** Writes one side. Each side can be written once; repeating the same box is allowed. */
  async put(side: Side, box: string): Promise<PutResult> {
    if (this.expired()) await this.clear();
    const existing = this.kv.get<string>(side);
    if (existing !== undefined) return existing === box ? "unchanged" : "conflict";
    if (this.kv.get<number>("created") === undefined) {
      const now = Date.now();
      this.kv.put("created", now);
      await this.ctx.storage.setAlarm(now + PAIRING_TTL_MS);
    }
    this.kv.put(side, box);
    return "stored";
  }

  /**
   * Marks a signup ticket `jti` as spent until `exp` (keyed as `"ticket:" + jti`,
   * which cannot collide with a 16-char base32 pairing id). Returns `true` on the
   * first call and `false` if already spent.
   */
  async consumeTicket(exp: number): Promise<boolean> {
    const now = Date.now();
    const existingExp = this.kv.get<number>("ticket_exp");
    if (existingExp !== undefined && now < existingExp) {
      return false;
    }
    this.kv.put("ticket_exp", exp);
    const maxRetention = now + 7 * 24 * 60 * 60 * 1000;
    const alarmAt = Math.max(now + 60_000, Math.min(exp + 60_000, maxRetention));
    await this.ctx.storage.setAlarm(alarmAt);
    return true;
  }

  override async alarm(): Promise<void> {
    await this.clear();
  }

  /** Alarms can run late, so reads also check the age. */
  private expired(): boolean {
    const created = this.kv.get<number>("created");
    return created !== undefined && Date.now() >= created + PAIRING_TTL_MS;
  }

  private async clear(): Promise<void> {
    await this.ctx.storage.deleteAlarm();
    await this.ctx.storage.deleteAll();
  }
}
