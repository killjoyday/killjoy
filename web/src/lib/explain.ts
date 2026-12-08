// Groups GET /rules/{id}/explain pieces by device and app or site, for display
// on the rule detail screen. Nothing about what counts is decided here: Rust
// (killjoy-view / killjoy-engine) produces the pieces and totals, and this shapes
// them for reading.

import type { AggregateExplanation, Basis, CountedPiece, Source, TimeMs } from '../api/types';
import { sectionName, serviceName } from './catalog';
import { count, duration } from './format';

export type ExplainUnit = 'seconds' | 'items' | 'opens';

export interface ExplainPiece {
  event: string;
  start: TimeMs;
  end: TimeMs;
  value: number;
  basis?: Basis;
}

export interface ExplainActivityGroup {
  key: string;
  label: string;
  detail?: string;
  total: number;
  pieces: ExplainPiece[];
}

export interface ExplainDeviceGroup {
  device: string;
  name: string;
  thisDevice: boolean;
  /** The authoritative total this device contributed to the rule's count. */
  total: number;
  /** Sum of the listed pieces for this device. */
  piecesTotal: number;
  /** Positive when the device reported more than the synced pieces held here (e.g. open interval or unreadable detail stream). */
  unaccounted: number;
  activities: ExplainActivityGroup[];
}

export interface GroupedAggregate {
  aggregate: AggregateExplanation;
  unit: ExplainUnit;
  total: number;
  devices: ExplainDeviceGroup[];
}

export interface GroupOptions {
  thisDeviceId: string;
  thisDeviceName: string;
  webApp?: boolean;
  clientName: (id: string) => string;
}

export function explainUnit(source: Source): ExplainUnit {
  if (source === 'target_items') return 'items';
  if (source === 'target_opens') return 'opens';
  return 'seconds';
}

export function formatExplainValue(value: number, unit: ExplainUnit): string {
  if (unit === 'seconds') return duration(value);
  if (unit === 'items') return `${count(value)} ${Math.round(value) === 1 ? 'item' : 'items'}`;
  return `${count(value)} ${Math.round(value) === 1 ? 'open' : 'opens'}`;
}

/** Plain-language label for why a piece counted, or null for old core/usage events and opens. */
export function basisLabel(basis?: Basis): string | null {
  if (basis === 'active') return 'active';
  if (basis === 'audible') return 'audio playing';
  if (basis === 'video') return 'video playing';
  if (basis === 'unobserved') return 'activity unknown';
  return null;
}

export function pieceActivity(piece: CountedPiece): { key: string; label: string; detail?: string } {
  const locus = piece.domain ?? piece.app;
  if (piece.section && piece.service) {
    return {
      key: `section:${piece.service}/${piece.section}:${locus ?? ''}`,
      label: sectionName(piece.service, piece.section),
      ...(locus ? { detail: locus } : {}),
    };
  }
  if (piece.service) {
    return {
      key: `service:${piece.service}:${locus ?? ''}`,
      label: serviceName(piece.service),
      ...(locus ? { detail: locus } : {}),
    };
  }
  if (piece.domain) return { key: `domain:${piece.domain}`, label: piece.domain };
  if (piece.app) return { key: `app:${piece.app}`, label: piece.app };
  return { key: 'unknown', label: 'Unknown' };
}

function pieceValue(piece: CountedPiece, unit: ExplainUnit): number {
  if (unit === 'seconds') return Math.max(0, piece.end - piece.start) / 1000;
  if (unit === 'items') return piece.items ?? 0;
  return 1;
}

function groupPieces(pieces: CountedPiece[], unit: ExplainUnit): { activities: ExplainActivityGroup[]; piecesTotal: number } {
  const byKey = new Map<string, { label: string; detail?: string; totalMs: number; totalWhole: number; pieces: ExplainPiece[] }>();
  let sumMs = 0;
  let sumWhole = 0;

  for (const p of pieces) {
    const act = pieceActivity(p);
    let entry = byKey.get(act.key);
    if (!entry) {
      entry = { label: act.label, detail: act.detail, totalMs: 0, totalWhole: 0, pieces: [] };
      byKey.set(act.key, entry);
    }
    const ms = Math.max(0, p.end - p.start);
    const val = pieceValue(p, unit);
    if (unit === 'seconds') {
      entry.totalMs += ms;
      sumMs += ms;
    } else {
      entry.totalWhole += val;
      sumWhole += val;
    }
    entry.pieces.push({
      event: p.event,
      start: p.start,
      end: p.end,
      value: val,
      ...(p.basis ? { basis: p.basis } : {}),
    });
  }

  const activities: ExplainActivityGroup[] = [...byKey.entries()]
    .map(([key, entry]) => {
      entry.pieces.sort((a, b) => a.start - b.start || a.event.localeCompare(b.event));
      return {
        key,
        label: entry.label,
        ...(entry.detail ? { detail: entry.detail } : {}),
        total: unit === 'seconds' ? entry.totalMs / 1000 : entry.totalWhole,
        pieces: entry.pieces,
      };
    })
    .sort((a, b) => b.total - a.total || a.label.localeCompare(b.label) || (a.detail ?? '').localeCompare(b.detail ?? ''));

  const piecesTotal = unit === 'seconds' ? sumMs / 1000 : sumWhole;
  return { activities, piecesTotal };
}

export function groupExplanation(agg: AggregateExplanation, opts: GroupOptions): GroupedAggregate {
  const unit = explainUnit(agg.source);
  const devices: ExplainDeviceGroup[] = [];

  if (!opts.webApp && (agg.own > 0 || agg.counted.length > 0)) {
    const { activities, piecesTotal } = groupPieces(agg.counted, unit);
    const diff = agg.own - piecesTotal;
    devices.push({
      device: opts.thisDeviceId,
      name: opts.thisDeviceName,
      thisDevice: true,
      total: agg.own,
      piecesTotal,
      unaccounted: unit === 'seconds' ? (Math.abs(diff) >= 1 ? diff : 0) : diff,
      activities,
    });
  }

  const otherByDevice = new Map<string, CountedPiece[]>();
  for (const p of agg.other_counted ?? []) {
    const id = p.device;
    if (!id) continue;
    const list = otherByDevice.get(id) ?? [];
    list.push(p);
    otherByDevice.set(id, list);
  }

  const seenOther = new Set<string>();
  for (const c of agg.contributions ?? []) {
    seenOther.add(c.device);
    const pieces = otherByDevice.get(c.device) ?? [];
    const { activities, piecesTotal } = groupPieces(pieces, unit);
    const diff = c.value - piecesTotal;
    devices.push({
      device: c.device,
      name: c.name ?? opts.clientName(c.device),
      thisDevice: false,
      total: c.value,
      piecesTotal,
      unaccounted: unit === 'seconds' ? (Math.abs(diff) >= 1 ? diff : 0) : diff,
      activities,
    });
  }

  // Defensive: if other_counted names a device absent from contributions, still show it.
  for (const [id, pieces] of otherByDevice) {
    if (seenOther.has(id)) continue;
    const { activities, piecesTotal } = groupPieces(pieces, unit);
    devices.push({
      device: id,
      name: opts.clientName(id),
      thisDevice: false,
      total: piecesTotal,
      piecesTotal,
      unaccounted: 0,
      activities,
    });
  }

  devices.sort((a, b) => b.total - a.total || Number(b.thisDevice) - Number(a.thisDevice) || a.name.localeCompare(b.name));

  return {
    aggregate: agg,
    unit,
    total: agg.value,
    devices,
  };
}
