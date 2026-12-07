import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { ProposalItem, RuleState, UnlockDecision, UnlockRequestView } from '../api/types';
import { acceptText, awaitsMe, personName, retireConsequence, retireText, ruleName, ruleParagraph, ruleSentence } from '../lib/describe';
import { clock, date, relative } from '../lib/format';
import { describeAcceptedProposal, mappingEffectLines, mappingSentence, proposalKindLabel } from '../lib/proposals';
import { href } from '../lib/route';
import {
  api,
  clientName,
  connection,
  ctx,
  currentNow,
  now,
  proposals,
  proposalsError,
  refreshProposals,
  refreshRules,
  refreshUnlockRequests,
  rules,
  unlockRequests,
  webApp,
  zone,
} from '../state/store';
import { Confirm, Empty, Field, Loading } from '../ui/common';
import { ProposalsNote } from '../ui/rights';

interface Outcome {
  heading: string;
  lines: string[];
  ruleLink?: { id: string; label: string };
}

function senderLabel(item: ProposalItem): string {
  return item.sender_name ?? clientName(item.sender);
}

export function Proposals() {
  const list_ = proposals.value;
  const err = proposalsError.value;
  const allRules = rules.value ?? [];
  const c = ctx.value;
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [accepting, setAccepting] = useState<ProposalItem | null>(null);
  const [declining, setDeclining] = useState<ProposalItem | null>(null);
  const [declineReason, setDeclineReason] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const findRule = (id: string): RuleState | undefined => allRules.find((r) => r.rule.id === id);
  const waiting = allRules.filter((r) => awaitsMe(r, c));
  const incomingUnlocks = (unlockRequests.value ?? []).filter((r) => r.status === 'open' && r.can_answer);
  const [acceptingRule, setAcceptingRule] = useState<RuleState | null>(null);
  const [answeringUnlock, setAnsweringUnlock] = useState<{ req: UnlockRequestView; decision: UnlockDecision } | null>(null);
  const [unlockNote, setUnlockNote] = useState('');

  const confirmAnswerUnlock = async () => {
    if (!answeringUnlock) return;
    setBusy(true);
    setError(null);
    try {
      const note = unlockNote.trim();
      const res = await api.answerUnlockRequest(answeringUnlock.req.event, {
        decision: answeringUnlock.decision,
        ...(note ? { note } : {}),
      });
      setOutcome({
        heading:
          answeringUnlock.decision === 'grant'
            ? `Granted unlock for ${answeringUnlock.req.rule_name || answeringUnlock.req.rule}`
            : `Declined unlock for ${answeringUnlock.req.rule_name || answeringUnlock.req.rule}`,
        lines: [
          answeringUnlock.decision === 'grant' && res.lifted_until
            ? `Opens for ${answeringUnlock.req.opens_minutes} minutes (until ${clock(res.lifted_until, zone.value)}).`
            : note
              ? `Recorded with note: “${note}”.`
              : 'Recorded.',
        ],
      });
      setAnsweringUnlock(null);
      setUnlockNote('');
      await Promise.all([refreshUnlockRequests(), refreshRules()]);
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const confirmAcceptRule = async () => {
    if (!acceptingRule) return;
    setBusy(true);
    setError(null);
    try {
      await api.acceptRule(acceptingRule.rule.id);
      setOutcome({
        heading: `Accepted ${acceptingRule.rule.name || 'the rule'}`,
        lines: ['It counts from now on, on all your devices.'],
        ruleLink: { id: acceptingRule.rule.id, label: `View ${acceptingRule.rule.name || 'the rule'}` },
      });
      setAcceptingRule(null);
      await refreshRules();
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const confirmAccept = async () => {
    if (!accepting) return;
    setBusy(true);
    setError(null);
    try {
      const accepted = await api.acceptProposal(accepting.event);
      const nowCtx = { ...c, now: currentNow() };
      const lines = describeAcceptedProposal(accepted, accepting, nowCtx);
      const link = accepted.added
        ? { id: accepted.added.rule.id, label: `View ${accepted.added.rule.name || 'the new rule'}` }
        : accepting.retire
          ? { id: accepting.retire, label: `View ${ruleName(accepting.retire, nowCtx)}` }
          : undefined;
      setOutcome({
        heading: `Accepted proposal from ${senderLabel(accepting)}`,
        lines,
        ruleLink: link,
      });
      setAccepting(null);
      await Promise.all([refreshProposals(), refreshRules()]);
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const confirmDecline = async () => {
    if (!declining) return;
    setBusy(true);
    setError(null);
    try {
      const reason = declineReason.trim();
      await api.declineProposal(declining.event, reason ? { reason } : {});
      setOutcome({
        heading: `Declined proposal from ${senderLabel(declining)}`,
        lines: [reason ? `Recorded with reason: “${reason}”. No rules were changed.` : 'No rules were changed.'],
      });
      setDeclining(null);
      setDeclineReason('');
      await refreshProposals();
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const acceptTargetRule = accepting?.retire ? findRule(accepting.retire) : undefined;

  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>Proposals</h1>
          <p>
            {list_ === null
              ? 'Changes suggested by apps and agents.'
              : list_.length === 0
                ? 'No open proposals waiting for your decision.'
                : `${list_.length} open ${list_.length === 1 ? 'proposal' : 'proposals'} waiting for your decision. Nothing takes effect until you confirm it.`}
          </p>
        </div>
      </header>

      <ProposalsNote />
      {outcome && (
        <div class="statement measure" role="status" style={{ marginBottom: '24px' }}>
          <div class="spread">
            <h3>{outcome.heading}</h3>
            <button type="button" class="button quiet small" onClick={() => setOutcome(null)}>
              Dismiss
            </button>
          </div>
          <div class="stack" style={{ marginTop: '6px' }}>
            {outcome.lines.map((line, i) => (
              <p key={i}>{line}</p>
            ))}
            {outcome.ruleLink && (
              <p class="small">
                <a href={href(`rules/${outcome.ruleLink.id}`)}>{outcome.ruleLink.label}</a>
              </p>
            )}
          </div>
        </div>
      )}

      {incomingUnlocks.length > 0 && (
        <section class="section">
          <div class="section-head">
            <h2>Unlock requests</h2>
            <p>Someone is asking you to temporarily open a block. Check their condition before granting.</p>
          </div>
          <ul class="list">
            {incomingUnlocks.map((req) => (
              <li key={req.event} class="row-item">
                <div class="row-main">
                  <div class="spread">
                    <strong>{req.rule_name || req.rule}</strong>
                    <span class="muted small">
                      {req.opens_minutes} min · expires {clock(req.expires_at, zone.value)}
                    </span>
                  </div>
                  <p class="small">
                    Covers: {req.target_summary} · from {req.requester_device_name ?? personName(req.requester, c)}
                  </p>
                  {req.condition && (
                    <p class="small">
                      <strong>Condition:</strong> {req.condition}
                    </p>
                  )}
                  {req.note && <p class="muted small">Note: “{req.note}”</p>}
                  {!webApp.value && (
                    <div class="controls" style={{ marginTop: '8px' }}>
                      <button
                        type="button"
                        class="button primary small"
                        disabled={connection.value === 'offline'}
                        onClick={() => {
                          setError(null);
                          setUnlockNote('');
                          setAnsweringUnlock({ req, decision: 'grant' });
                        }}
                      >
                        Approve ({req.opens_minutes} min)
                      </button>
                      <button
                        type="button"
                        class="button small"
                        disabled={connection.value === 'offline'}
                        onClick={() => {
                          setError(null);
                          setUnlockNote('');
                          setAnsweringUnlock({ req, decision: 'decline' });
                        }}
                      >
                        Decline
                      </button>
                    </div>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}

      {waiting.length > 0 && (
        <section class="section">
          <div class="section-head">
            <h2>Rules waiting for you</h2>
            <p>Someone else made these rules about you. None of them counts until you accept it.</p>
          </div>
          <ul class="list">
            {waiting.map((state) => (
              <WaitingRuleRow
                key={state.rule.id}
                state={state}
                onAccept={() => {
                  setError(null);
                  setAcceptingRule(state);
                }}
              />
            ))}
          </ul>
        </section>
      )}

      {incomingUnlocks.length > 0 && (
        <section class="section">
          <div class="section-head">
            <h2>Unlock requests</h2>
            <p>Someone is asking you to temporarily open a block. Check their condition before granting.</p>
          </div>
          <ul class="list">
            {incomingUnlocks.map((req) => (
              <li key={req.event} class="row-item">
                <div class="row-main">
                  <div class="spread">
                    <strong>{req.rule_name || req.rule}</strong>
                    <span class="muted small">
                      {req.opens_minutes} min · expires {clock(req.expires_at, zone.value)}
                    </span>
                  </div>
                  <p class="small">
                    Covers: {req.target_summary} · from {req.requester_device_name ?? personName(req.requester, c)}
                  </p>
                  {req.condition && (
                    <p class="small">
                      <strong>Condition:</strong> {req.condition}
                    </p>
                  )}
                  {req.note && <p class="muted small">Note: “{req.note}”</p>}
                  {!webApp.value && (
                    <div class="controls" style={{ marginTop: '8px' }}>
                      <button
                        type="button"
                        class="button primary small"
                        disabled={connection.value === 'offline'}
                        onClick={() => {
                          setError(null);
                          setUnlockNote('');
                          setAnsweringUnlock({ req, decision: 'grant' });
                        }}
                      >
                        Approve ({req.opens_minutes} min)
                      </button>
                      <button
                        type="button"
                        class="button small"
                        disabled={connection.value === 'offline'}
                        onClick={() => {
                          setError(null);
                          setUnlockNote('');
                          setAnsweringUnlock({ req, decision: 'decline' });
                        }}
                      >
                        Decline
                      </button>
                    </div>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}

      {waiting.length > 0 && (
        <div class="section section-head">
          <h2>Proposals</h2>
          <p>Changes suggested by apps and agents</p>
        </div>
      )}
      {err && !list_ ? (
        <div class="state" role="alert">
          <h2>Can’t load proposals</h2>
          <p>The service said: {err}</p>
          <div class="actions">
            <button type="button" class="button" onClick={() => void refreshProposals()}>
              Try again
            </button>
          </div>
        </div>
      ) : !list_ ? (
        <Loading what="Loading proposals" />
      ) : list_.length === 0 ? (
        <Empty title="No open proposals">
          <p>
            {webApp.value
              ? 'When an app or agent suggests adding a rule, removing one, or putting something in a category, it appears here, and you confirm or decline it on a device.'
              : 'When an app or agent suggests adding a rule, removing one, or putting something in a category, it appears here for you to confirm or decline.'}
          </p>
        </Empty>
      ) : (
        <ul class="list">
          {list_.map((item) => (
            <ProposalRow
              key={item.event}
              item={item}
              retireTarget={item.retire ? findRule(item.retire) : undefined}
              onAccept={() => {
                setError(null);
                setAccepting(item);
              }}
              onDecline={() => {
                setError(null);
                setDeclineReason('');
                setDeclining(item);
              }}
            />
          ))}
        </ul>
      )}

      <Confirm
        open={answeringUnlock !== null}
        title={
          answeringUnlock?.decision === 'grant'
            ? `Approve ${answeringUnlock.req.opens_minutes}-minute unlock?`
            : 'Decline this unlock request?'
        }
        confirm={answeringUnlock?.decision === 'grant' ? 'Approve unlock' : 'Decline'}
        busy={busy}
        error={error}
        onConfirm={confirmAnswerUnlock}
        onClose={() => setAnsweringUnlock(null)}
      >
        {answeringUnlock?.req.condition && (
          <p>
            <strong>Condition:</strong> {answeringUnlock.req.condition}
          </p>
        )}
        {answeringUnlock?.req.note && <p class="muted">Requester wrote: “{answeringUnlock.req.note}”</p>}
        <Field label="Note (optional)">
          <input
            type="text"
            maxLength={500}
            value={unlockNote}
            onInput={(e) => setUnlockNote(e.currentTarget.value)}
          />
        </Field>
      </Confirm>

      <Confirm
        open={accepting !== null}
        title="Accept this proposal?"
        confirm="Accept proposal"
        busy={busy}
        error={error}
        onConfirm={confirmAccept}
        onClose={() => setAccepting(null)}
      >
        {accepting?.add && (
          <>
            <p>
              This adds the {accepting.add.kind}{' '}
              <strong style={{ fontWeight: 600 }}>{accepting.add.name || 'unnamed rule'}</strong>:{' '}
              {ruleSentence(accepting.add, c)}
            </p>
            <p class="muted small">
              {accepting.add.kind === 'allow'
                ? 'An allow wins against an existing block only after standing for that block’s retirement terms.'
                : retireText(accepting.add, c)}
            </p>
          </>
        )}
        {accepting?.retire && (
          <p>
            {acceptTargetRule
              ? `Starts retiring ${acceptTargetRule.rule.name || 'the rule'}: ${retireConsequence(acceptTargetRule.rule, { ...c, now: currentNow() })}`
              : `Starts retiring ${ruleName(accepting.retire, c)} on its normal retirement terms.`}
          </p>
        )}
        {accepting?.mapping && (
          <>
            <p>{mappingSentence(accepting.mapping, c)} This changes it for everyone on the account, as a change you made here.</p>
            {mappingEffectLines(accepting.mapping, accepting.mapping_effect, c).map((line, i) => (
              <p key={i} class="muted small">
                {line}
              </p>
            ))}
          </>
        )}
      </Confirm>

      <Confirm
        open={acceptingRule !== null}
        title={`Accept ${acceptingRule?.rule.name || 'this rule'}?`}
        confirm="Accept rule"
        busy={busy}
        error={error}
        onConfirm={confirmAcceptRule}
        onClose={() => setAcceptingRule(null)}
      >
        {acceptingRule && (
          <>
            <p>{ruleSentence(acceptingRule.rule, c)}</p>
            {acceptText(acceptingRule, c).map((line, i) => (
              <p key={i} class={i ? 'muted' : ''}>
                {line}
              </p>
            ))}
          </>
        )}
      </Confirm>

      <Confirm
        open={declining !== null}
        title="Decline this proposal?"
        confirm="Decline proposal"
        busy={busy}
        error={error}
        onConfirm={confirmDecline}
        onClose={() => setDeclining(null)}
      >
        <p>
          No rule or category changes will be made. Your decision is recorded so this proposal leaves the inbox on all your devices.
        </p>
        <Field label="Reason (optional)" help="Recorded with the decline so the sender can see why.">
          <input
            type="text"
            class="wide"
            placeholder="Keep the current rule for now"
            value={declineReason}
            onInput={(e) => setDeclineReason(e.currentTarget.value)}
          />
        </Field>
      </Confirm>
    </div>
  );
}

function ProposalRow({
  item,
  retireTarget,
  onAccept,
  onDecline,
}: {
  item: ProposalItem;
  retireTarget?: RuleState;
  onAccept: () => void;
  onDecline: () => void;
}) {
  const c = ctx.value;
  const t = now.value;
  const tz = zone.value;
  const at = item.received ?? item.time;
  const offline = connection.value === 'offline';

  return (
    <li class="proposal">
      <div class="proposal-body stack">
        <div class="title">
          <h3>{proposalKindLabel(item)}</h3>
          <span class="muted small">from {senderLabel(item)}</span>
          {item.sender_kind && <span class="tag">{item.sender_kind}</span>}
          <time class="faint small" title={`${date(at, tz, t)} ${clock(at, tz)}`}>
            {relative(at, t)}
          </time>
        </div>

        {item.reason && <p class="proposal-reason">“{item.reason}”</p>}

        {item.add && (
          <div class="proposal-change">
            <div class="row" style={{ gap: '8px' }}>
              <strong style={{ fontWeight: 600 }}>{item.add.name || 'Unnamed rule'}</strong>
              <span class="tag">{item.add.kind}</span>
            </div>
            {ruleParagraph(item.add, c).map((p, i) => (
              <p key={i} class={i ? 'muted small' : ''}>
                {p}
              </p>
            ))}
            <p class="faint small">{retireText(item.add, c)}</p>
          </div>
        )}

        {item.retire && (
          <div class="proposal-change">
            <div class="row" style={{ gap: '8px' }}>
              <span class="muted small">Retire:</span>
              <a href={href(`rules/${item.retire}`)}>
                <strong style={{ fontWeight: 600 }}>
                  {retireTarget?.rule.name || ruleName(item.retire, c)}
                </strong>
              </a>
              {retireTarget && <span class="tag">{retireTarget.rule.kind}</span>}
            </div>
            {retireTarget ? (
              <>
                <p class="muted">{ruleSentence(retireTarget.rule, c)}</p>
                <p class="faint small">{retireConsequence(retireTarget.rule, c)}</p>
              </>
            ) : (
              <p class="muted small">Rule {item.retire}</p>
            )}
          </div>
        )}

        {item.mapping && (
          <div class="proposal-change">
            <p>{mappingSentence(item.mapping, c)}</p>
            {mappingEffectLines(item.mapping, item.mapping_effect, c).map((line, i) => (
              <p key={i} class="muted small">
                {line}
              </p>
            ))}
          </div>
        )}
      </div>

      {!webApp.value && (
        <div class="controls">
          <button type="button" class="button small" disabled={offline} onClick={onAccept}>
            Accept…
          </button>
          <button type="button" class="button quiet small" disabled={offline} onClick={onDecline}>
            Decline…
          </button>
        </div>
      )}
    </li>
  );
}

function WaitingRuleRow({ state, onAccept }: { state: RuleState; onAccept: () => void }) {
  const c = ctx.value;
  const t = now.value;
  const tz = zone.value;
  const offline = connection.value === 'offline';
  const rule = state.rule;
  return (
    <li class="proposal">
      <div class="proposal-body stack">
        <div class="title">
          <h3>{rule.name || 'Unnamed rule'}</h3>
          <span class="tag">{rule.kind}</span>
          <span class="muted small">from {personName(rule.owner, c)}</span>
          {state.received !== undefined && (
            <time class="faint small" title={`${date(state.received, tz, t)} ${clock(state.received, tz)}`}>
              {relative(state.received, t)}
            </time>
          )}
        </div>
        <div class="proposal-change">
          {ruleParagraph(rule, c).map((p, i) => (
            <p key={i} class={i ? 'muted small' : ''}>
              {p}
            </p>
          ))}
          <p class="faint small">Only {personName(rule.owner, c)} can retire it once you accept.</p>
        </div>
      </div>
      {webApp.value ? (
        <p class="controls muted small">Accept it on one of your devices.</p>
      ) : (
        <div class="controls">
          <button type="button" class="button small" disabled={offline} onClick={onAccept}>
            Accept…
          </button>
        </div>
      )}
    </li>
  );
}
