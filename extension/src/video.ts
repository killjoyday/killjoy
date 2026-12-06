// Whether the person is plainly watching a video in a tab, muted or not
// (`docs/browser.md`, "Muted video"). The content script in each frame
// reports the facts about the videos playing in it; the background combines
// the frames of the active tab with this rule. Idle time in front of a tab
// counts while it plays sound or while this says a video is being watched.

/** What a frame's content script knows about one playing video. */
export interface VideoFacts {
  /** Not paused, not ended, and it has a frame to show. */
  playing: boolean;
  /** The `loop` attribute: background clips on landing pages and GIF-like clips. */
  loop: boolean;
  /**
   * How much of it is inside the browser's viewport, in CSS pixels squared.
   * For a video in an iframe this is measured against the top-level
   * viewport (IntersectionObserver's implicit root), clipped by the iframe.
   */
  visibleArea: number;
  /** It is, or is inside, the document's fullscreen element. */
  fullscreen: boolean;
  /** It is shown in a picture-in-picture window. */
  pictureInPicture: boolean;
}

/** One frame's report: whether its document is visible, and its playing videos. */
export interface FrameVideos {
  visible: boolean;
  videos: VideoFacts[];
}

/**
 * The share of the viewport a playing video must cover. A watch page's
 * player covers 40–100% of the viewport, theatre and fullscreen more; an
 * autoplay advert in a corner covers 2–8%, and an inline article video
 * 10–20%. A quarter sits between them.
 */
export const MIN_VIEWPORT_SHARE = 0.25;

/**
 * Whether a video in the tab is plainly being watched: in a frame whose
 * document is visible, one video is playing, isn't a looping clip, and
 * covers at least [`MIN_VIEWPORT_SHARE`] of the viewport or is fullscreen.
 * A video in picture-in-picture counts whatever its frame's visibility or
 * size, since its window floats above everything. `viewportArea` is the top
 * frame's viewport in CSS pixels squared; until it is known only
 * fullscreen and picture-in-picture count.
 *
 * The caller decides whether the tab itself is in front: only the active
 * tab of the focused window is ever reported.
 */
export function plainlyWatching(
  viewportArea: number | null,
  frames: Iterable<FrameVideos>
): boolean {
  for (const frame of frames) {
    for (const video of frame.videos) {
      if (!video.playing) continue;
      if (video.pictureInPicture) return true;
      if (!frame.visible || video.loop) continue;
      if (video.fullscreen) return true;
      if (
        viewportArea !== null &&
        viewportArea > 0 &&
        video.visibleArea >= MIN_VIEWPORT_SHARE * viewportArea
      ) {
        return true;
      }
    }
  }
  return false;
}

/** A frame's report as the background receives it from a content script. */
export interface VideoReport {
  type: "video_report";
  /** Whether this frame's document is visible. */
  visible: boolean;
  /** The viewport in CSS pixels squared, from the top frame only. */
  viewportArea: number | null;
  videos: VideoFacts[];
}

/** Reads a `video_report` message, or `null` if it isn't one. */
export function parseVideoReport(message: unknown): VideoReport | null {
  if (!message || typeof message !== "object") return null;
  const m = message as Record<string, unknown>;
  if (m.type !== "video_report" || !Array.isArray(m.videos)) return null;
  const videos: VideoFacts[] = [];
  for (const v of m.videos) {
    if (!v || typeof v !== "object") return null;
    const f = v as Record<string, unknown>;
    videos.push({
      playing: f.playing === true,
      loop: f.loop === true,
      visibleArea: typeof f.visibleArea === "number" && Number.isFinite(f.visibleArea) ? f.visibleArea : 0,
      fullscreen: f.fullscreen === true,
      pictureInPicture: f.pictureInPicture === true,
    });
  }
  return {
    type: "video_report",
    visible: m.visible === true,
    viewportArea:
      typeof m.viewportArea === "number" && Number.isFinite(m.viewportArea) ? m.viewportArea : null,
    videos,
  };
}

/** The frames of each tab that have videos playing, by tab id and frame id. */
export class TabVideos {
  private readonly tabs = new Map<number, Map<number, VideoReport>>();

  /** Records a frame's report; a report with no videos forgets the frame. */
  record(tabId: number, frameId: number, report: VideoReport): void {
    let frames = this.tabs.get(tabId);
    if (report.videos.length === 0 && (frameId !== 0 || report.viewportArea === null)) {
      frames?.delete(frameId);
      if (frames && frames.size === 0) this.tabs.delete(tabId);
      return;
    }
    if (!frames) {
      frames = new Map();
      this.tabs.set(tabId, frames);
    }
    frames.set(frameId, report);
  }

  /** A frame navigated or went away; frame 0 takes the whole tab with it. */
  forgetFrame(tabId: number, frameId: number): void {
    if (frameId === 0) {
      this.tabs.delete(tabId);
      return;
    }
    const frames = this.tabs.get(tabId);
    frames?.delete(frameId);
    if (frames && frames.size === 0) this.tabs.delete(tabId);
  }

  /** Keeps only the frames that still exist in the tab. */
  keepFrames(tabId: number, frameIds: Iterable<number>): void {
    const frames = this.tabs.get(tabId);
    if (!frames) return;
    const keep = new Set(frameIds);
    for (const id of [...frames.keys()]) {
      if (!keep.has(id)) frames.delete(id);
    }
    if (frames.size === 0) this.tabs.delete(tabId);
  }

  forgetTab(tabId: number): void {
    this.tabs.delete(tabId);
  }

  /** Whether a video is plainly being watched in the tab. */
  watching(tabId: number | null): boolean {
    if (tabId === null) return false;
    const frames = this.tabs.get(tabId);
    if (!frames) return false;
    const viewportArea = frames.get(0)?.viewportArea ?? null;
    return plainlyWatching(viewportArea, frames.values());
  }
}
