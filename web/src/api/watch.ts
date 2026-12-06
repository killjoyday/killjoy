// GET /watch over fetch, so the bearer token travels in a header rather than
// the URL (EventSource can't send headers). Server-sent events are parsed
// here, and the stream reconnects with a growing pause when it drops.
// The server doesn't replay what was missed, so `onOpen` tells the
// dashboard to fetch fresh data after every (re)connection.

import type { WatchMessage } from './types';
import type { Api } from './client';

export interface WatchHandlers {
  onMessage: (message: WatchMessage) => void;
  onOpen: () => void;
  onDown: (reason: 'offline' | 'unauthorized') => void;
}

/** Splits an SSE byte stream into messages. Exported for tests. */
export class SseParser {
  private buffer = '';
  private data: string[] = [];

  /** Feeds text; returns the `data` of each complete message. */
  push(text: string): string[] {
    this.buffer += text;
    const out: string[] = [];
    let newline: number;
    while ((newline = this.buffer.search(/\r\n|\r|\n/)) >= 0) {
      const line = this.buffer.slice(0, newline);
      const width = this.buffer.startsWith('\r\n', newline) ? 2 : 1;
      this.buffer = this.buffer.slice(newline + width);
      if (line === '') {
        if (this.data.length) out.push(this.data.join('\n'));
        this.data = [];
      } else if (line.startsWith('data:')) {
        this.data.push(line.slice(5).replace(/^ /, ''));
      }
      // `event:`, `id:`, `retry:` and comments (keep-alives) need nothing:
      // the data carries its own kind.
    }
    return out;
  }
}

const PAUSES = [500, 1000, 2000, 5000, 10000];

/** Opens the stream and keeps it open until the returned function is called. */
export function watch(api: Api, handlers: WatchHandlers): () => void {
  let stopped = false;
  let controller: AbortController | null = null;
  let attempt = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const schedule = () => {
    if (stopped) return;
    const pause = PAUSES[Math.min(attempt, PAUSES.length - 1)]!;
    attempt += 1;
    timer = setTimeout(run, pause);
  };

  const run = async () => {
    if (stopped) return;
    controller = new AbortController();
    let response: Response;
    try {
      response = await fetch('/v1/watch', {
        headers: { ...api.authHeader(), Accept: 'text/event-stream' },
        signal: controller.signal,
        cache: 'no-store',
        credentials: 'omit',
      });
    } catch {
      if (stopped) return;
      handlers.onDown('offline');
      api.report('offline');
      schedule();
      return;
    }
    if (response.status === 401) {
      handlers.onDown('unauthorized');
      api.report('unauthorized');
      return; // A new token is needed; retrying won't help.
    }
    if (!response.ok || !response.body) {
      handlers.onDown('offline');
      schedule();
      return;
    }
    attempt = 0;
    api.report('ok');
    handlers.onOpen();
    const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
    const parser = new SseParser();
    try {
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        for (const data of parser.push(value)) {
          try {
            handlers.onMessage(JSON.parse(data) as WatchMessage);
          } catch {
            // A message this version can't read; skip it.
          }
        }
      }
    } catch {
      // Dropped connection.
    }
    if (stopped) return;
    handlers.onDown('offline');
    api.report('offline');
    schedule();
  };

  void run();
  return () => {
    stopped = true;
    if (timer) clearTimeout(timer);
    controller?.abort();
  };
}
