import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { Decision, Label, Mapping, StoredEvent } from '../api/types';
import {
  allCategories,
  blocksUsing,
  categories,
  categoryName,
  categoryParent,
  categoryShortName,
  categoryTree,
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
  sectionMappedCategories,
  sectionName,
  sectionsOf,
  services,
  serviceName,
  servicesWithSections,
  subcategoriesOf,
  type CategoryNode,
  type Member,
  type MemberKind,
} from '../lib/catalog';
import { ruleName } from '../lib/describe';
import { durationWords, list, relative } from '../lib/format';
import { href, route } from '../lib/route';
import { useLoad, useWatch } from '../state/hooks';
import { api, clientName, connection, ctx, currentNow, devices, now, rules } from '../state/store';
import { Confirm, ErrorState, Field, Loading, Segmented, useId } from '../ui/common';
import { mapCapNote, mapProblem, proposals } from '../state/rights';

function parseLabel(text: string | null): Label {
  if (text?.startsWith('service:')) return { service: text.slice(8) };
  if (text?.startsWith('category:')) return { category: text.slice(9) };
  return { category: categories.includes('video') ? 'video' : (categories[0] ?? 'social') };
}

function memberText(m: Member): string {
  if (m.kind === 'service') return serviceName(m.value);
  if (m.kind === 'section') return sectionName(m.service, m.section);
  return m.value;
}

const KIND_WORDS: Record<MemberKind, string> = {
  service: 'Services',
  section: 'Sections',
  app: 'Apps',
  domain: 'Websites',
};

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
  const tree = categoryTree(allCategories(changes));

  const renderCategory = (node: CategoryNode) => {
    const label: Label = { category: node.path };
    const n = effectiveMembers(label, changes).length;
    return (
      <li key={labelKey(label)}>
        <a href={href('categories', { label: labelKey(label) })} aria-current={labelKey(label) === key ? 'true' : undefined}>
          <span>{node.name}</span>
          <span class="muted num">{n}</span>
        </a>
        {node.children.length > 0 && <ul class="label-sub">{node.children.map(renderCategory)}</ul>}
      </li>
    );
  };

  return (
    <nav class="label-list" aria-label="Categories and services">
      <h2 class="label">Categories</h2>
      <ul>{tree.map(renderCategory)}</ul>
      <details open={'service' in current}>
        <summary class="label">Services</summary>
        <ul>
          {services.map((s) => {
            const label: Label = { service: s };
            return (
              <li key={labelKey(label)}>
                <a href={href('categories', { label: labelKey(label) })} aria-current={labelKey(label) === key ? 'true' : undefined}>
                  <span>{serviceName(s)}</span>
                  <span class="muted num">{effectiveMembers(label, changes).length}</span>
                </a>
              </li>
            );
          })}
        </ul>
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

  const kinds: MemberKind[] = 'category' in label ? ['service', 'section', 'app', 'domain'] : ['app', 'domain'];
  const name = labelText(label);
  const heading = 'category' in label ? categoryShortName(label.category) : serviceName(label.service);
  const parentCat = 'category' in label ? categoryParent(label.category) : null;
  const subcats = 'category' in label ? subcategoriesOf(label.category, allCategories(changes)) : [];
  const serviceParent = 'service' in label ? defaultCategoryOf(label.service) : null;
  const knownServiceSections = 'service' in label ? sectionsOf(label.service) : [];

  // In the web app, the grant may not allow taking things out; a device can be asked instead.
  const removeBarred = mapProblem('remove');
  const askRemove = removeBarred !== null && proposals.mapping !== null;
  const [asked, setAsked] = useState<string | null>(null);

  const remove = async () => {
    if (!removing) return;
    setBusy(true);
    setError(null);
    try {
      const mapping: Mapping = { op: 'remove', member: memberMatcher(removing), label };
      if (askRemove) {
        await proposals.mapping!(mapping);
        setAsked(`Asked. A device will ask whether to take ${memberText(removing)} out of ${name}.`);
      } else {
        await api.changeMapping(mapping);
      }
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
        <h2 id="label-name">{heading}</h2>
        {parentCat && (
          <span class="muted small">
            under <a href={href('categories', { label: `category:${parentCat}` })}>{categoryName(parentCat)}</a>
          </span>
        )}
        {serviceParent && (
          <span class="muted small">
            in <a href={href('categories', { label: `category:${serviceParent}` })}>{categoryName(serviceParent)}</a>
          </span>
        )}
      </div>
      {parentCat && (
        <p class="muted measure small" style={{ marginBottom: '6px' }}>
          Subcategory of <a href={href('categories', { label: `category:${parentCat}` })}>{categoryName(parentCat)}</a>: rules on{' '}
          {categoryName(parentCat)} cover {heading} too.
        </p>
      )}
      {subcats.length > 0 && (
        <p class="muted measure small" style={{ marginBottom: '6px' }}>
          Includes {subcats.length === 1 ? 'subcategory' : 'subcategories'}:{' '}
          {subcats.map((sub, i) => (
            <span key={sub}>
              {i > 0 && ', '}
              <a href={href('categories', { label: `category:${sub}` })}>{categoryShortName(sub)}</a>
            </span>
          ))}
          .
        </p>
      )}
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
                    <span class={m.kind === 'service' || m.kind === 'section' ? '' : 'mono'}>{memberText(m)}</span>
                    {changed && (
                      <span class="muted small">
                        added {relative(changed.received ?? changed.time, now.value)}
                        {addedBy(changed.sender)}
                      </span>
                    )}
                    <button
                      type="button"
                      class="button quiet small"
                      aria-label={`Remove ${memberText(m)} from ${name}`}
                      disabled={connection.value === 'offline' || (removeBarred !== null && !askRemove)}
                      title={removeBarred ?? undefined}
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

      {'service' in label && knownServiceSections.length > 0 && (
        <div style={{ marginTop: '20px' }}>
          <h3 class="label">Known sections</h3>
          <ul class="list tight members">
            {knownServiceSections.map((sec) => {
              const mapped = sectionMappedCategories(label.service, sec, changes);
              return (
                <li key={sec}>
                  <span>{sectionName(label.service, sec)}</span>
                  <span class="muted small">
                    {mapped.length > 0 ? (
                      <>
                        mapped to{' '}
                        {mapped.map((cat, i) => (
                          <span key={cat}>
                            {i > 0 && ', '}
                            <a href={href('categories', { label: `category:${cat}` })}>{categoryName(cat)}</a>
                          </span>
                        ))}
                      </>
                    ) : serviceParent ? (
                      `inherits ${categoryName(serviceParent)}`
                    ) : (
                      'unmapped'
                    )}
                  </span>
                </li>
              );
            })}
          </ul>
        </div>
      )}

      {removed.length > 0 && (
        <details style={{ marginTop: '20px' }}>
          <summary class="small">Removed from {name} ({removed.length})</summary>
          <ul class="list tight members">
            {removed.map((e) => {
              const m = memberOf((e.data as Mapping).member)!;
              return (
                <li key={e.id}>
                  <span class={m.kind === 'service' || m.kind === 'section' ? '' : 'mono'}>{memberText(m)}</span>
                  <span class="muted small">removed {relative(e.received ?? e.time, now.value)}</span>
                  <AddBack label={label} member={m} />
                </li>
              );
            })}
          </ul>
        </details>
      )}

      {asked && (
        <p role="status" style={{ marginTop: '12px' }}>
          {asked}
        </p>
      )}

      <AddMember label={label} kinds={kinds} />

      <Confirm
        open={removing !== null}
        title={`Remove ${removing ? memberText(removing) : ''} from ${name}?`}
        confirm={askRemove ? 'Ask a device' : 'Remove it'}
        busy={busy}
        error={error}
        onConfirm={remove}
        onClose={() => setRemoving(null)}
      >
        {askRemove && <p>{removeBarred} A device shows the request, and it is taken out only if it’s accepted there.</p>}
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
  const barred = mapProblem('add');
  return (
    <button
      type="button"
      class="button quiet small"
      disabled={busy || connection.value === 'offline' || barred !== null}
      title={barred ?? undefined}
      onClick={() => {
        setBusy(true);
        api.changeMapping({ op: 'add', member: memberMatcher(member), label }).finally(() => setBusy(false));
      }}
    >
      Add back
    </button>
  );
}

const DEFAULT_SECTION_SERVICE = servicesWithSections.includes('youtube') ? 'youtube' : (servicesWithSections[0] ?? '');

function AddMember({ label, kinds }: { label: Label; kinds: MemberKind[] }) {
  const [kind, setKind] = useState<MemberKind>(kinds.includes('domain') ? 'domain' : kinds[0]!);
  const [value, setValue] = useState('');
  const [sectionService, setSectionService] = useState<string>(DEFAULT_SECTION_SERVICE);
  const [sectionId, setSectionId] = useState<string>(() => sectionsOf(DEFAULT_SECTION_SERVICE)[0] ?? '');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const listId = useId('members');
  const options = kind === 'service' ? services : kind === 'app' ? knownApps : knownDomains;
  const clean = kind === 'domain' ? cleanDomain(value) : value.trim();
  const knownSections = sectionsOf(sectionService);
  const validSection = kind === 'section' && sectionService !== '' && knownSections.includes(sectionId);
  const canAdd = kind === 'section' ? validSection : clean.length > 0;
  const name = labelText(label);
  const addBarred = mapProblem('add');
  // In the web app, the grant may not allow adding; a device can be asked instead.
  const askAdd = addBarred !== null && proposals.mapping !== null;
  const capNote = mapCapNote();

  const add = async () => {
    setBusy(true);
    setError(null);
    setDone(null);
    try {
      const member: Member =
        kind === 'section'
          ? { kind: 'section', service: sectionService, section: sectionId, value: `${sectionService}/${sectionId}` }
          : { kind, value: clean };
      const mapping: Mapping = { op: 'add', member: memberMatcher(member), label };
      if (askAdd) {
        await proposals.mapping!(mapping);
        setDone(`Asked. A device will ask whether to put ${memberText(member)} under ${name}.`);
      } else {
        await api.changeMapping(mapping);
        setDone(`${memberText(member)} now counts as ${name}.`);
      }
      if (kind !== 'section') setValue('');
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
        if (canAdd) void add();
      }}
    >
      <h3 class="label">Add to {name}</h3>
      <Segmented
        label="Kind"
        value={kind}
        options={kinds.map((k): [MemberKind, string] => [
          k,
          k === 'service' ? 'Service' : k === 'section' ? 'Section' : k === 'app' ? 'App' : 'Website',
        ])}
        onChange={(k) => {
          setKind(k);
          setValue('');
          setError(null);
          setDone(null);
        }}
      />
      {kind === 'section' ? (
        <div class="row" style={{ alignItems: 'flex-end' }}>
          <Field label="Service">
            <select
              value={sectionService}
              onChange={(e) => {
                const next = e.currentTarget.value;
                setSectionService(next);
                setSectionId(sectionsOf(next)[0] ?? '');
              }}
            >
              {servicesWithSections.map((s) => (
                <option key={s} value={s}>
                  {serviceName(s)}
                </option>
              ))}
            </select>
          </Field>
          <Field label="Section">
            <select value={sectionId} onChange={(e) => setSectionId(e.currentTarget.value)}>
              {knownSections.map((sec) => (
                <option key={sec} value={sec}>
                  {sec.replace(/[_-]+/g, ' ').replace(/^\w/, (ch) => ch.toUpperCase())}
                </option>
              ))}
            </select>
          </Field>
          <button
            type="submit"
            class="button"
            disabled={!canAdd || busy || connection.value === 'offline' || (addBarred !== null && !askAdd)}
            title={addBarred ?? undefined}
          >
            {askAdd ? 'Ask a device' : 'Add'}
          </button>
        </div>
      ) : (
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
          <button
            type="submit"
            class="button"
            disabled={!canAdd || busy || connection.value === 'offline' || (addBarred !== null && !askAdd)}
            title={addBarred ?? undefined}
          >
            {askAdd ? 'Ask a device' : 'Add'}
          </button>
        </div>
      )}
      <p class="muted small">
        {askAdd
          ? `${addBarred} You can ask for it instead: a device shows the request, and it is added only if it’s accepted there.`
          : kind === 'section'
            ? 'Adding applies at once on every device. Only sections the catalogue knows can be mapped.'
            : 'Adding applies at once on every device. A website includes its subdomains.'}
      </p>
      {capNote && !askAdd && <p class="muted small">{capNote}</p>}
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

/**
 * Who added a member, when it wasn't a device, and what an app's or agent's
 * cap on blocks means for it: its addition counts only for blocks it could
 * have added itself (`docs/security.md`, decision F).
 */
function addedBy(sender: string): string {
  const client = devices.value?.find((d) => d.id === sender);
  if (!client || client.kind === 'device') return '';
  const cap = client.grant?.rules?.add_block?.max_retire_ms;
  const by = ` by ${clientName(sender)}`;
  return cap === null || cap === undefined
    ? by
    : `${by}, so it counts only for blocks that can be retired within ${durationWords(cap)}`;
}
