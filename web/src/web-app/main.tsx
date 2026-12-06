// The web app: the dashboard's screens, answered from the account through
// the relay instead of from a device. See docs/web-app.md.

import { render } from 'preact';
import { AccountApi } from '../account/account-api';
import { online, phase, Session } from '../account/session';
import type { watch } from '../api/watch';
import { proposals } from '../state/rights';
import { start, useBackend } from '../state/store';
import { WebApp } from './WebApp';
import '../styles.css';

const root = document.getElementById('app')!;
let session: Session | null = null;
const draw = () => render(<WebApp session={session} />, root);

/** Hears the session's changes as the store hears /watch. */
function following(s: Session): typeof watch {
  return (api, handlers) => {
    handlers.onOpen();
    let was = online.value;
    const offOnline = online.subscribe((up) => {
      if (up === was) return;
      was = up;
      if (up) {
        api.report('ok');
        handlers.onOpen();
      } else {
        handlers.onDown('offline');
        api.report('offline');
      }
    });
    const offMessages = s.onMessage(handlers.onMessage);
    api.report('ok');
    return () => {
      offOnline();
      offMessages();
    };
  };
}

Session.open().then(
  (s) => {
    session = s;
    const api = new AccountApi(s);
    proposals.rule = (rule) => api.proposeRule(rule);
    proposals.retire = (id) => api.proposeRetire(id);
    proposals.mapping = (mapping) => api.proposeMapping(mapping);
    useBackend(api, following(s));
    // The screens start once the account's events are in.
    phase.subscribe((p) => {
      if (p.kind === 'joined' && p.ready) start();
    });
    draw();
  },
  (error: unknown) => {
    phase.value = { kind: 'failed', message: error instanceof Error ? error.message : String(error) };
    draw();
  },
);
draw();
