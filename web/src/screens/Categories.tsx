import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { Decision, Label, Mapping, StoredEvent } from '../api/types';
import {
  blocksUsing,
  categories,
  categoryName,
  cleanDomain,
  defaultCategoryOf,
  effectiveMembers,
  knownApps,
  knownDomains,
  labelKey,
  labelText,
  mappingChanges,
  memberKey,
  memberMatcher,
  memberOf,
  services,
  serviceName,
  type Member,
  type MemberKind,
} from '../lib/catalog';
import { ruleName } from '../lib/describe';
import { durationWords, list, relative } from '../lib/format';
import { href, route } from '../lib/route';
import { useLoad, useWatch } from '../state/hooks';
import { api, connection, ctx, currentNow, now, rules } from '../state/store';
import { Confirm, ErrorState, Field, Loading, Segmented, useId } from '../ui/common';
import { mapProblem } from '../state/rights';

function parseLabel(text: string | null): Label {
  if (text?.startsWith('service:')) return { service: text.slice(8) };
  if (text?.startsWith('category:')) return { category: text.slice(9) };
  return { category: categories.includes('video') ? 'video' : (categories[0] ?? 'social') };
}

function memberText(m: Member): string {
  return m.kind === 'service' ? serviceName(m.value) : m.value;
}

const KIND_WORDS: Record<MemberKind, string> = { service: 'Services', app: 'Apps', domain: 'Websites' };

export function Categories() {
  const label = parseLabel(route.value.query.get('label'));
  const events = useLoad(() => api.allEvents({ type: 'core/mapping', stream_class: 'rules', from: 0, to: currentNow() + 60_000 }), []);
  useWatch((m) => {
    if (m.kind === 'event' && m.event.type === 'core/mapping') events.reload();
  });

  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>Categories</h1>
          <p>Which apps and websites count as what. Rules that name a category or service use these.</p>
        </div>
      </header>
      {mapProblem() && (
        <p class="notice" role="note">
          {mapProblem()} Change categories on a device.
        </p>
      )}
      <Lookup />
      {events.error ? (
        <ErrorState error={events.error} retry={events.reload} what="the mapping changes" />
      ) : !events.data ? (
        <Loading what="Loading categories" />
      ) : (
        <div class="split">
          <LabelList current={label} events={events.data} />
          <LabelDetail key={labelKey(label)} label={label} events={events.data} />
        </div>
      )}
    </div>
  );
}

function LabelList({ current, events }: { current: Label; events: StoredEvent[] }) {
  const changes = mappingChanges(events);
  const key = labelKey(current);
  const link = (label: Label, text: string, n: number) => (
    <li key={labelKey(label)}>
      <a href={href('categories', { label: labelKey(label) })} aria-current={labelKey(label) === key ? 'true' : undefined}>
        <span>{text}</span>
        <span class="muted num">{n}</span>
      </a>
    </li>
  );
  return (
    <nav class="label-list" aria-label="Categories and services">
      <h2 class="label">Categories</h2>
      <ul>{categories.map((c) => link({ category: c }, categoryName(c), effectiveMembers({ category: c }, changes).length))}</ul>
      <details open={'service' in current}>
        <summary class="label">Services</summary>
        <ul>{services.map((s) => link({ service: s }, serviceName(s), effectiveMembers({ service: s }, changes).length))}</ul>
      </details>
    </nav>
  );
}

function LabelDetail({ label, events }: { label: Label; events: StoredEvent[] }) {
  const c = ctx.value;
  const changes = mappingChanges(events);
  const members = effectiveMembers(label, changes);
  const lastChange = new Map<string, StoredEvent>();
  for (const ch of changes) {
    if (labelKey(ch.mapping.label) !== labelKey(label)) continue;
    const m = memberOf(ch.mapping.member);
    if (m) lastChange.set(memberKey(m), ch.event);
  }
  const removed = [...lastChange.entries()]
    .filter(([k, e]) => (e.data as Mapping).op === 'remove' && !members.some((m) => memberKey(m) === k))
    .map(([, e]) => e);
  const blocks = blocksUsing(label, rules.value ?? []);
  const [removing, setRemoving] = useState<Member | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const kinds: MemberKind[] = 'category' in label ? ['service', 'app', 'domain'] : ['app', 'domain'];
  const name = labelText(label);
  const parent = 'service' in label ? defaultCategoryOf(label.service) : null;

  const remove = async () => {
    if (!removing) return;
    setBusy(true);
    setError(null);
    try {
      await api.changeMapping({ op: 'remove', member: memberMatcher(removing), label });
      setRemoving(null);
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section aria-labelledby="label-name">
      <div class="section-head">
        <h2 id="label-name">{name}</h2>
        {parent && (
          <span class="muted small">
            in <a href={href('categories', { label: `category:${parent}` })}>{categoryName(parent)}</a>
          </span>
        )}
      </div>
      <p class="muted measure small">
        {blocks.length > 0 ? (
          <>
            Used by {list(blocks.map((b) => ruleName(b.rule.id, c)))}. Adding to {name} applies at once. Removing
            something makes {blocks.length > 1 ? 'those blocks' : 'that block'} looser, so it only counts against each
            after the block’s retirement delay.
          </>
        ) : (
          <>No block names {name} right now, so changes here apply at once.</>
        )}
      </p>

      {kinds.map((k) => {
        const ms = members.filter((m) => m.kind === k).sort((a, b) => memberText(a).localeCompare(memberText(b)));
        if (ms.length === 0) return null;
        return (
          <div key={k} style={{ marginTop: '20px' }}>
            <h3 class="label">{KIND_WORDS[k]}</h3>
            <ul class="list tight members">
              {ms.map((m) => {
                const changed = lastChange.get(memberKey(m));
                return (
                  <li key={memberKey(m)}>
                    <span class={m.kind === 'service' ? '' : 'mono'}>{memberText(m)}</span>
                    {changed && <span class="muted small">added {relative(changed.received ?? changed.time, now.value)}</span>}
                    <button
                      type="button"
                      class="button quiet small"
                      aria-label={`Remove ${memberText(m)} from ${name}`}
                      disabled={connection.value === 'offline' || mapProblem('remove') !== null}
                      onClick={() => {
                        setError(null);
                        setRemoving(m);
                      }}
                    >
                      Remove…
                    </button>
                  </li>
                );
              })}
            </ul>
          </div>
        );
      })}
      {members.length === 0 && <p class="muted" style={{ marginTop: '16px' }}>Nothing is in {name}.</p>}

      {removed.length > 0 && (
        <details style={{ marginTop: '20px' }}>
          <summary class="small">Removed from {name} ({removed.length})</summary>
          <ul class="list tight members">
            {removed.map((e) => {
              const m = memberOf((e.data as Mapping).member)!;
              return (
                <li key={e.id}>
                  <span class={m.kind === 'service' ? '' : 'mono'}>{memberText(m)}</span>
                  <span class="muted small">removed {relative(e.received ?? e.time, now.value)}</span>
                  <AddBack label={label} member={m} />
                </li>
              );
            })}
          </ul>
        </details>
      )}

      <AddMember label={label} kinds={kinds} />

      <Confirm
        open={removing !== null}
        title={`Remove ${removing ? memberText(removing) : ''} from ${name}?`}
        confirm="Remove it"
        busy={busy}
        error={error}
        onConfirm={remove}
        onClose={() => setRemoving(null)}
      >
        <p>
          {removing && memberText(removing)} will no longer count as {name} on any of your devices.
        </p>
        {blocks.length > 0 ? (
          <ul>
            {blocks.map((b) => {
              const delay = b.rule.retire?.delay_ms ?? 0;
              return (
                <li key={b.rule.id}>
                  {ruleName(b.rule.id, c)}: {delay > 0 ? `keeps covering it for ${durationWords(delay)}` : 'stops covering it at once'}
                  {b.rule.retire?.approver ? ', and only with approval' : ''}
                  {b.rule.retire?.not_before !== undefined && b.rule.retire.not_before > now.value ? ', and not before its end' : ''}.
                </li>
              );
            })}
          </ul>
        ) : (
          <p>No block names {name}, so this applies at once.</p>
        )}
      </Confirm>
    </section>
  );
}

function AddBack({ label, member }: { label: Label; member: Member }) {
  const [busy, setBusy] = useState(false);
  return (
    <button
      type="button"
      class="button quiet small"
      disabled={busy || connection.value === 'offline' || mapProblem('add') !== null}
      onClick={() => {
        setBusy(true);
        api.changeMapping({ op: 'add', member: memberMatcher(member), label }).finally(() => setBusy(false));
      }}
    >
      Add back
    </button>
  );
}

function AddMember({ label, kinds }: { label: Label; kinds: MemberKind[] }) {
  const [kind, setKind] = useState<MemberKind>(kinds.includes('domain') ? 'domain' : kinds[0]!);
  const [value, setValue] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const listId = useId('members');
  const options = kind === 'service' ? services : kind === 'app' ? knownApps : knownDomains;
  const clean = kind === 'domain' ? cleanDomain(value) : value.trim();
  const name = labelText(label);

  const add = async () => {
    setBusy(true);
    setError(null);
    setDone(null);
    try {
      await api.changeMapping({ op: 'add', member: memberMatcher({ kind, value: clean }), label });
      setDone(`${kind === 'service' ? serviceName(clean) : clean} now counts as ${name}.`);
      setValue('');
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      class="stack"
      style={{ marginTop: '28px' }}
      onSubmit={(e) => {
        e.preventDefault();
        if (clean) void add();
      }}
    >
      <h3 class="label">Add to {name}</h3>
      <Segmented
        label="Kind"
        value={kind}
        options={kinds.map((k): [MemberKind, string] => [k, k === 'service' ? 'Service' : k === 'app' ? 'App' : 'Website'])}
        onChange={(k) => {
          setKind(k);
          setValue('');
        }}
      />
      <div class="row" style={{ alignItems: 'flex-end' }}>
        <Field label={kind === 'service' ? 'Service' : kind === 'app' ? 'App id' : 'Domain'}>
          <input
            type="text"
            list={listId}
            spellcheck={false}
            autocomplete="off"
            placeholder={kind === 'domain' ? 'example.com' : kind === 'app' ? 'org.example.app' : 'youtube'}
            value={value}
            onInput={(e) => setValue(e.currentTarget.value)}
          />
        </Field>
        <datalist id={listId}>
          {options.map((o) => (
            <option key={o} value={o} />
          ))}
        </datalist>
        <button type="submit" class="button" disabled={!clean || busy || connection.value === 'offline' || mapProblem('add') !== null}>
          Add
        </button>
      </div>
      <p class="muted small">Adding applies at once on every device. A website includes its subdomains.</p>
      {error && (
        <p class="error-text" role="alert">
          {error}
        </p>
      )}
      {done && <p role="status">{done}</p>}
    </form>
  );
}

// ------------------------------------------------------------------ lookup

function Lookup() {
  const c = ctx.value;
  const [text, setText] = useState('');
  const [kind, setKind] = useState<'domain' | 'app'>('domain');
  const [result, setResult] = useState<{ asked: string; decision: Decision } | null>(null);
  const [error, setError] = useState<string | null>(null);

  const look = async () => {
    const v = text.trim();
    if (!v) return;
    setError(null);
    const isDomain = kind === 'domain';
    const domain = cleanDomain(v);
    try {
      const decision = await api.decide(isDomain ? { domain } : { app: v });
      setResult({ asked: isDomain ? domain : v, decision });
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    }
  };

  const a = result?.decision.activity;
  return (
    <section class="section" aria-labelledby="lookup-head">
      <h2 class="label" id="lookup-head">
        Where does it go?
      </h2>
      <form
        class="row"
        aria-labelledby="lookup-head"
        onSubmit={(e) => {
          e.preventDefault();
          void look();
        }}
      >
        <Segmented label="Look up a" value={kind} options={[['domain', 'Website'], ['app', 'App']]} onChange={setKind} />
        <input
          id="lookup"
          type="search"
          aria-label={kind === 'domain' ? 'Website' : 'App id'}
          spellcheck={false}
          placeholder={kind === 'domain' ? 'youtube.com' : 'org.mozilla.firefox'}
          value={text}
          onInput={(e) => setText(e.currentTarget.value)}
        />
        <button type="submit" class="button" disabled={!text.trim() || connection.value === 'offline'}>
          Look up
        </button>
      </form>
      <p class="help" style={{ marginBottom: '28px' }}>
        As the service resolves it now, including your changes below.
      </p>
      {error && <p class="error-text">{error}</p>}
      {result && a && (
        <p role="status" style={{ marginTop: '10px' }}>
          <span class="mono">{result.asked}</span>{' '}
          {a.service || a.category ? (
            <>
              is {a.service ? <a href={href('categories', { label: `service:${a.service}` })}>{serviceName(a.service)}</a> : 'no known service'}
              {a.category && (
                <>
                  , in <a href={href('categories', { label: `category:${a.category}` })}>{categoryName(a.category)}</a>
                </>
              )}
              .
            </>
          ) : (
            'isn’t in any category. Add it to one below.'
          )}{' '}
          {result.decision.allowed
            ? 'Nothing restricts it right now.'
            : `Restricted now by ${list(result.decision.restrictions.map((r) => ruleName(r.rule, c)))}.`}
        </p>
      )}
    </section>
  );
}
