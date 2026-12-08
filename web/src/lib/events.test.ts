import { describe, expect, it } from 'vitest';
import { eventText } from './events';
import type { StoredEvent } from '../api/types';

const ctx = { zone: 'UTC', now: 0, rules: { r_a: 'Video budget' } };

function ev(type: string, data: unknown): StoredEvent {
  return { id: 'e', stream: 's', stream_class: 'detail', sender: 'c', type, time: 0, data, trusted: true };
}

describe('eventText', () => {
  it('describes core events', () => {
    expect(eventText(ev('core/usage', { seconds: 90, domain: 'youtube.com', service: 'youtube' }), ctx)).toBe('YouTube (youtube.com) for 2m');
    expect(eventText(ev('core/session', { kind: 'open', app: 'firefox', cause: 'notification' }), ctx)).toBe('Opened firefox from a notification');
    expect(
      eventText(ev('core/session', { kind: 'open', app: 'firefox', domain: 'youtube.com', service: 'youtube', section: 'shorts', from: { app: 'firefox' } }), ctx),
    ).toBe('Opened YouTube (youtube.com), shorts');
    expect(eventText(ev('core/receipt', { kind: 'attempt', rule: 'r_a', action: 'block', app: 'firefox', detail: 'youtube.com' }), ctx)).toBe(
      'Tried to open: block on firefox, youtube.com (Video budget)',
    );
    expect(eventText(ev('core/mapping', { op: 'add', member: { domain: 'nebula.tv' }, label: { category: 'video' } }), ctx)).toBe('Added nebula.tv to Video');
    expect(eventText(ev('core/retire', { rule: 'r_a' }), ctx)).toBe('Requested removal of Video budget');
  });

  it('shows the scalar fields of other types', () => {
    expect(eventText(ev('app.focus/session', { minutes: 25, label: 'Deep work', tags: [] }), ctx)).toBe('minutes 25, label Deep work');
  });
});
