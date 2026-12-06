import { useState } from 'preact/hooks';
import type { Matcher } from '../api/types';
import {
  categories,
  categoryName,
  knownApps,
  knownDomains,
  sectionName,
  sectionsOf,
  serviceName,
  services,
  servicesWithSections,
} from '../lib/catalog';
import { matcherLabel } from '../lib/describe';
import { ctx, devices } from '../state/store';
import { useId } from './common';

export type MatcherKind = 'category' | 'service' | 'app' | 'domain' | 'section' | 'device' | 'local';

const KIND_NAMES: Record<MatcherKind, string> = {
  category: 'Category',
  service: 'Service',
  app: 'App',
  domain: 'Website',
  section: 'Section of a service',
  device: 'Everything on a device',
  local: 'Selection on a device',
};

export function kindName(m: Matcher): string {
  const k = Object.keys(m)[0] as MatcherKind;
  return KIND_NAMES[k] ?? k;
}

/** Adds matchers: pick a kind, then a value. */
export function MatcherAdder({
  onAdd,
  kinds = ['category', 'service', 'app', 'domain', 'section', 'device', 'local'],
  label = 'Add',
}: {
  onAdd: (m: Matcher) => void;
  kinds?: MatcherKind[];
  label?: string;
}) {
  const [kind, setKind] = useState<MatcherKind>(kinds[0]!);
  const [value, setValue] = useState('');
  const [service, setService] = useState(servicesWithSections[0] ?? 'youtube');
  const [device, setDevice] = useState('');
  const listId = useId('dl');
  const deviceList = (devices.value ?? []).filter((d) => d.kind === 'device');
  const chosenDevice = device || deviceList[0]?.id || '';

  const build = (): Matcher | null => {
    const v = value.trim();
    switch (kind) {
      case 'category':
        return v ? { category: v } : null;
      case 'service':
        return v ? { service: v } : null;
      case 'app':
        return v ? { app: v } : null;
      case 'domain': {
        const domain = v.replace(/^https?:\/\//, '').replace(/\/.*$/, '').toLowerCase();
        return domain ? { domain } : null;
      }
      case 'section':
        return v ? { section: { service, section: v } } : null;
      case 'device':
        return chosenDevice ? { device: chosenDevice } : null;
      case 'local':
        return chosenDevice && v ? { local: { device: chosenDevice, token: v } } : null;
    }
  };
  const ready = build() !== null;
  const add = () => {
    const m = build();
    if (!m) return;
    onAdd(m);
    setValue('');
  };

  return (
    <div class="fields" onKeyDown={(e) => e.key === 'Enter' && (e.target as HTMLElement).tagName === 'INPUT' && (e.preventDefault(), add())}>
      <label class="field">
        <span>Kind</span>
        <select
          value={kind}
          onChange={(e) => {
            setKind(e.currentTarget.value as MatcherKind);
            setValue('');
          }}
        >
          {kinds.map((k) => (
            <option key={k} value={k}>
              {KIND_NAMES[k]}
            </option>
          ))}
        </select>
      </label>
      {kind === 'category' && (
        <label class="field">
          <span>Category</span>
          <select value={value} onChange={(e) => setValue(e.currentTarget.value)}>
            <option value="">Choose…</option>
            {categories.map((c) => (
              <option key={c} value={c}>
                {categoryName(c)}
              </option>
            ))}
          </select>
        </label>
      )}
      {kind === 'service' && (
        <label class="field">
          <span>Service</span>
          <select value={value} onChange={(e) => setValue(e.currentTarget.value)}>
            <option value="">Choose…</option>
            {services.map((s) => (
              <option key={s} value={s}>
                {serviceName(s)}
              </option>
            ))}
          </select>
        </label>
      )}
      {(kind === 'app' || kind === 'domain') && (
        <label class="field">
          <span>{kind === 'app' ? 'App id' : 'Domain'}</span>
          <input
            type="text"
            list={listId}
            placeholder={kind === 'app' ? 'com.example.app or firefox' : 'example.com'}
            value={value}
            onInput={(e) => setValue(e.currentTarget.value)}
            spellcheck={false}
            autocapitalize="off"
          />
          <datalist id={listId}>
            {(kind === 'app' ? knownApps : knownDomains).map((v) => (
              <option key={v} value={v} />
            ))}
          </datalist>
        </label>
      )}
      {kind === 'section' && (
        <>
          <label class="field">
            <span>Service</span>
            <select
              value={service}
              onChange={(e) => {
                setService(e.currentTarget.value);
                setValue('');
              }}
            >
              {servicesWithSections.map((s) => (
                <option key={s} value={s}>
                  {serviceName(s)}
                </option>
              ))}
            </select>
          </label>
          <label class="field">
            <span>Section</span>
            <select value={value} onChange={(e) => setValue(e.currentTarget.value)}>
              <option value="">Choose…</option>
              {sectionsOf(service).map((s) => (
                <option key={s} value={s}>
                  {sectionName(service, s).replace(`${serviceName(service)} `, '')}
                </option>
              ))}
            </select>
          </label>
        </>
      )}
      {(kind === 'device' || kind === 'local') && (
        <label class="field">
          <span>Device</span>
          <select value={chosenDevice} onChange={(e) => setDevice(e.currentTarget.value)}>
            {deviceList.length === 0 && <option value="">No devices known</option>}
            {deviceList.map((d) => (
              <option key={d.id} value={d.id}>
                {d.name}
                {d.this_device ? ' (this device)' : ''}
              </option>
            ))}
          </select>
        </label>
      )}
      {kind === 'local' && (
        <label class="field">
          <span>Selection token</span>
          <input type="text" value={value} onInput={(e) => setValue(e.currentTarget.value)} spellcheck={false} />
        </label>
      )}
      <button type="button" class="button" disabled={!ready} onClick={add}>
        {label}
      </button>
    </div>
  );
}

/** Chips for chosen matchers, each removable. */
export function MatcherChips({ items, onRemove, empty }: { items: { id: string; value: Matcher }[]; onRemove: (id: string) => void; empty: string }) {
  if (items.length === 0) return <p class="faint small">{empty}</p>;
  return (
    <ul class="chips" style={{ listStyle: 'none', padding: 0, margin: 0 }}>
      {items.map((m) => (
        <li key={m.id} class="chip">
          <span class="kind">{kindName(m.value)}</span>
          <span>{matcherLabel(m.value, ctx.value)}</span>
          <button type="button" aria-label={`Remove ${matcherLabel(m.value, ctx.value)}`} onClick={() => onRemove(m.id)}>
            ×
          </button>
        </li>
      ))}
    </ul>
  );
}
