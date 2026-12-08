// Killjoy video watcher: a content script in every frame (`all_frames`) that
// tells the background which videos are playing in the frame and how much of
// the viewport they cover, so a muted video the person is plainly watching
// keeps idle time counting (`docs/browser.md`, "Muted video"). The rule
// itself is in `video.ts`; this only gathers facts.
//
// Cost: nothing polls. It listens for media events (captured at the
// document, so videos a page swaps in are seen when they start), fullscreen,
// picture-in-picture, visibility and, in the top frame, resizes, and watches
// playing videos with one IntersectionObserver. Reports are debounced and
// sent only when they change. While a video plays, a check every 30 seconds
// notices one the page removed without pausing it.

import { ext } from "./browser-api";
import type { VideoFacts, VideoReport } from "./video";

const api = ext();
const isTop = window === window.top;
const REPORT_DELAY_MS = 500;
const RECHECK_MS = 30_000;

/** Videos that have started playing in this frame and are still connected. */
const tracked = new Set<HTMLVideoElement>();
/** Visible area of each tracked video, from the IntersectionObserver. */
const areas = new WeakMap<HTMLVideoElement, number>();

let lastSent: string | null = null;
let reportTimer: ReturnType<typeof setTimeout> | null = null;
let recheckTimer: ReturnType<typeof setInterval> | null = null;

const observer = new IntersectionObserver(
  (entries) => {
    for (const entry of entries) {
      const r = entry.intersectionRect;
      areas.set(
        entry.target as HTMLVideoElement,
        entry.isIntersecting ? r.width * r.height : 0
      );
    }
    schedule();
  },
  // The implicit root: the top-level viewport, even from a cross-origin
  // iframe. Steps of a tenth of the video's own area are enough to see it
  // cross a quarter of the viewport.
  { threshold: [0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1] }
);

function playing(v: HTMLVideoElement): boolean {
  return !v.paused && !v.ended && v.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA;
}

function facts(v: HTMLVideoElement): VideoFacts {
  const full = document.fullscreenElement;
  return {
    playing: playing(v),
    loop: v.loop,
    visibleArea: areas.get(v) ?? 0,
    fullscreen: full !== null && (full === v || full.contains(v)),
    pictureInPicture:
      "pictureInPictureElement" in document && document.pictureInPictureElement === v,
  };
}

function report(): VideoReport {
  const videos: VideoFacts[] = [];
  for (const v of [...tracked]) {
    if (!v.isConnected) {
      tracked.delete(v);
      observer.unobserve(v);
      continue;
    }
    const f = facts(v);
    if (f.playing) videos.push(f);
  }
  return {
    type: "video_report",
    visible: document.visibilityState === "visible",
    viewportArea: isTop ? window.innerWidth * window.innerHeight : null,
    videos,
  };
}

function send(force = false): void {
  reportTimer = null;
  const r = report();
  const anyPlaying = r.videos.length > 0;
  if (anyPlaying && recheckTimer === null) {
    recheckTimer = setInterval(() => send(), RECHECK_MS);
  } else if (!anyPlaying && recheckTimer !== null) {
    clearInterval(recheckTimer);
    recheckTimer = null;
  }
  // Frames other than the top one say nothing until a video plays there.
  if (!isTop && !anyPlaying && lastSent === null) return;
  const body = JSON.stringify(r);
  if (!force && body === lastSent) return;
  lastSent = body;
  try {
    api.runtime.sendMessage(r, () => {
      void api.runtime.lastError;
    });
  } catch {
    // The extension was reloaded; this script is orphaned.
  }
}

function schedule(): void {
  if (reportTimer !== null) return;
  reportTimer = setTimeout(() => send(), REPORT_DELAY_MS);
}

function track(target: EventTarget | null): void {
  if (!(target instanceof HTMLVideoElement)) return;
  if (!tracked.has(target)) {
    tracked.add(target);
    observer.observe(target);
  }
  schedule();
}

// Media events don't bubble, so listen in the capture phase.
for (const type of ["play", "playing", "pause", "ended", "emptied", "loadeddata"]) {
  document.addEventListener(type, (e) => track(e.target), true);
}
for (const type of ["enterpictureinpicture", "leavepictureinpicture"]) {
  document.addEventListener(type, (e) => track(e.target), true);
}
document.addEventListener("fullscreenchange", schedule);
document.addEventListener("visibilitychange", schedule);
if (isTop) {
  window.addEventListener("resize", schedule);
}
// A frame going away (an embed removed, a page left) plays nothing.
window.addEventListener("pagehide", () => {
  tracked.clear();
  send();
});

// The background asks again after it restarts.
api.runtime.onMessage.addListener((message: unknown) => {
  if (message && typeof message === "object" && (message as { type?: unknown }).type === "video_query") {
    send(true);
  }
});

if (isTop) schedule();
