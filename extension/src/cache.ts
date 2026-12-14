// Local fail-closed cache of active restrictions confirmed by `killjoyd`.
// Used while the local service is temporarily unavailable so restarts of
// `killjoyd` cannot silently lift known active blocks.

import type { BrowserDecision, BrowserRestriction } from "./protocol";

export interface SerializedDecisionCache {
  restrictions: Record<string, BrowserRestriction[]>;
  hiddenSections: Record<string, string[]>;
}

function keyFor(domain: string, section: string | null): string {
  return section ? `${domain}#${section}` : domain;
}

export class DecisionCache {
  private restrictions = new Map<string, BrowserRestriction[]>();
  private hiddenSections = new Map<string, string[]>();

  static fromJSON(data: unknown): DecisionCache {
    const cache = new DecisionCache();
    if (!data || typeof data !== "object") return cache;
    const raw = data as Partial<SerializedDecisionCache>;
    if (raw.restrictions && typeof raw.restrictions === "object") {
      for (const [k, v] of Object.entries(raw.restrictions)) {
        if (Array.isArray(v)) {
          cache.restrictions.set(k, v);
        }
      }
    }
    if (raw.hiddenSections && typeof raw.hiddenSections === "object") {
      for (const [k, v] of Object.entries(raw.hiddenSections)) {
        if (Array.isArray(v)) {
          cache.hiddenSections.set(k, v);
        }
      }
    }
    return cache;
  }

  toJSON(): SerializedDecisionCache {
    return {
      restrictions: Object.fromEntries(this.restrictions.entries()),
      hiddenSections: Object.fromEntries(this.hiddenSections.entries()),
    };
  }

  /**
   * Records an authoritative decision from the local service.
   */
  record(
    domain: string | null,
    section: string | null,
    decision: BrowserDecision
  ): boolean {
    let changed = false;
    if (domain) {
      const key = keyFor(domain, section);
      if (decision.restrictions.length > 0) {
        changed = JSON.stringify(this.restrictions.get(key)) !== JSON.stringify(decision.restrictions);
        this.restrictions.set(key, decision.restrictions);
      } else {
        changed = this.restrictions.delete(key);
      }
    }
    const service = decision.activity.service;
    if (service) {
      if (decision.hidden_sections && decision.hidden_sections.length > 0) {
        changed ||= JSON.stringify(this.hiddenSections.get(service)) !== JSON.stringify(decision.hidden_sections);
        this.hiddenSections.set(service, [...decision.hidden_sections]);
      } else {
        changed = this.hiddenSections.delete(service) || changed;
      }
    }
    return changed;
  }

  /**
   * Looks up any cached, still-active restrictions for `(domain, section, service)`.
   * Drops restrictions whose `ends_at` has already passed.
   */
  lookup(
    domain: string | null,
    section: string | null,
    service: string | null,
    nowMs: number
  ): BrowserDecision | null {
    if (!domain) return null;

    const active = (list: BrowserRestriction[] | undefined): BrowserRestriction[] =>
      (list ?? []).filter((r) => r.ends_at == null || r.ends_at > nowMs);

    const exactKey = keyFor(domain, section);
    const domainKey = keyFor(domain, null);

    const exactList = active(this.restrictions.get(exactKey));
    if (exactList.length === 0) this.restrictions.delete(exactKey);
    else this.restrictions.set(exactKey, exactList);

    const domainList = section ? active(this.restrictions.get(domainKey)) : [];
    if (section) {
      if (domainList.length === 0) this.restrictions.delete(domainKey);
      else this.restrictions.set(domainKey, domainList);
    }

    const byRule = new Map<string, BrowserRestriction>();
    for (const r of [...domainList, ...exactList]) {
      byRule.set(r.rule, r);
    }
    const restrictions = Array.from(byRule.values());
    const hidden = service ? (this.hiddenSections.get(service) ?? []) : [];

    if (restrictions.length === 0 && hidden.length === 0) {
      return null;
    }

    return {
      allowed: restrictions.length === 0,
      activity: {
        app: null,
        domain,
        service,
        category: null,
        section,
        local: null,
      },
      restrictions,
      hidden_sections: hidden,
    };
  }

  /** Returns true if a non-expired block is currently cached for this site. */
  hasActiveRestriction(domain: string | null, section: string | null, nowMs: number): boolean {
    if (!domain) return false;
    const hit = this.lookup(domain, section, null, nowMs);
    return hit !== null && !hit.allowed;
  }

  clear(): void {
    this.restrictions.clear();
    this.hiddenSections.clear();
  }
}
