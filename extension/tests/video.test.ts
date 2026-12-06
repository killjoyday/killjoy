import { describe, expect, it } from "vitest";
import {
  MIN_VIEWPORT_SHARE,
  TabVideos,
  parseVideoReport,
  plainlyWatching,
  type FrameVideos,
  type VideoFacts,
  type VideoReport,
} from "../src/video";

// A 1920×1080 viewport.
const VIEWPORT = 1920 * 1080;

function video(over: Partial<VideoFacts> = {}): VideoFacts {
  return {
    playing: true,
    loop: false,
    visibleArea: 1280 * 720,
    fullscreen: false,
    pictureInPicture: false,
    ...over,
  };
}

function frame(videos: VideoFacts[], visible = true): FrameVideos {
  return { visible, videos };
}

describe("plainlyWatching", () => {
  it("counts a large muted video playing in view", () => {
    // A watch page's player: 44% of the viewport.
    expect(plainlyWatching(VIEWPORT, [frame([video()])])).toBe(true);
  });

  it("doesn't count a small autoplay advert in a corner", () => {
    expect(plainlyWatching(VIEWPORT, [frame([video({ visibleArea: 400 * 225 })])])).toBe(false);
    // Nor an inline article video at a sixth of the viewport.
    expect(plainlyWatching(VIEWPORT, [frame([video({ visibleArea: 640 * 360 })])])).toBe(false);
  });

  it("draws the line at a quarter of the viewport", () => {
    const edge = MIN_VIEWPORT_SHARE * VIEWPORT;
    expect(plainlyWatching(VIEWPORT, [frame([video({ visibleArea: edge })])])).toBe(true);
    expect(plainlyWatching(VIEWPORT, [frame([video({ visibleArea: edge - 1 })])])).toBe(false);
  });

  it("counts a large video only while it plays: not paused or ended", () => {
    // The content script reports paused and ended videos as not playing.
    expect(plainlyWatching(VIEWPORT, [frame([video({ playing: false })])])).toBe(false);
  });

  it("counts fullscreen whatever the measured area", () => {
    expect(
      plainlyWatching(VIEWPORT, [frame([video({ fullscreen: true, visibleArea: 0 })])])
    ).toBe(true);
    expect(plainlyWatching(null, [frame([video({ fullscreen: true })])])).toBe(true);
  });

  it("counts picture-in-picture even when its tab's page is hidden", () => {
    const pip = video({ pictureInPicture: true, visibleArea: 0 });
    expect(plainlyWatching(VIEWPORT, [frame([pip], false)])).toBe(true);
    expect(plainlyWatching(VIEWPORT, [frame([{ ...pip, playing: false }], false)])).toBe(false);
  });

  it("counts a video in an iframe by its area in the top viewport", () => {
    // The top frame has no video; a YouTube embed covers half the viewport.
    const top = frame([]);
    const embed = frame([video({ visibleArea: 0.5 * VIEWPORT })]);
    expect(plainlyWatching(VIEWPORT, [top, embed])).toBe(true);
    // A small embed in a sidebar doesn't.
    expect(plainlyWatching(VIEWPORT, [top, frame([video({ visibleArea: 300 * 170 })])])).toBe(
      false
    );
  });

  it("doesn't count a hidden tab's video", () => {
    expect(plainlyWatching(VIEWPORT, [frame([video()], false)])).toBe(false);
  });

  it("doesn't count a looping clip such as a landing page's background video", () => {
    expect(plainlyWatching(VIEWPORT, [frame([video({ loop: true, visibleArea: VIEWPORT })])])).toBe(
      false
    );
  });

  it("needs the viewport for the share rule", () => {
    expect(plainlyWatching(null, [frame([video()])])).toBe(false);
  });

  it("is satisfied by any one video", () => {
    const ad = video({ visibleArea: 300 * 250 });
    const paused = video({ playing: false });
    expect(plainlyWatching(VIEWPORT, [frame([ad, paused])])).toBe(false);
    expect(plainlyWatching(VIEWPORT, [frame([ad, video()])])).toBe(true);
  });
});

function report(videos: VideoFacts[], viewportArea: number | null, visible = true): VideoReport {
  return { type: "video_report", visible, viewportArea, videos };
}

describe("TabVideos", () => {
  it("combines the top frame's viewport with an iframe's video", () => {
    const tabs = new TabVideos();
    tabs.record(1, 0, report([], VIEWPORT));
    expect(tabs.watching(1)).toBe(false);
    tabs.record(1, 7, report([video({ visibleArea: 0.4 * VIEWPORT })], null));
    expect(tabs.watching(1)).toBe(true);
    // Another tab knows nothing of it.
    expect(tabs.watching(2)).toBe(false);
    expect(tabs.watching(null)).toBe(false);
  });

  it("stops when the video ends, the frame goes or the page navigates", () => {
    const tabs = new TabVideos();
    tabs.record(1, 0, report([video()], VIEWPORT));
    expect(tabs.watching(1)).toBe(true);
    // The video ended: the frame reports nothing playing.
    tabs.record(1, 0, report([], VIEWPORT));
    expect(tabs.watching(1)).toBe(false);

    tabs.record(1, 0, report([], VIEWPORT));
    tabs.record(1, 3, report([video()], null));
    expect(tabs.watching(1)).toBe(true);
    // The embed was removed from the page without a last report.
    tabs.keepFrames(1, [0]);
    expect(tabs.watching(1)).toBe(false);

    tabs.record(1, 3, report([video()], null));
    tabs.forgetFrame(1, 0);
    expect(tabs.watching(1)).toBe(false);

    tabs.record(1, 0, report([video()], VIEWPORT));
    tabs.forgetTab(1);
    expect(tabs.watching(1)).toBe(false);
  });

  it("swapping the video element is just another report", () => {
    const tabs = new TabVideos();
    tabs.record(1, 0, report([video()], VIEWPORT));
    // The page replaced the element; the new one reports as it starts.
    tabs.record(1, 0, report([video({ visibleArea: 1000 * 600 })], VIEWPORT));
    expect(tabs.watching(1)).toBe(true);
  });
});

describe("parseVideoReport", () => {
  it("reads a report and rejects anything else", () => {
    expect(parseVideoReport({ type: "spa_url_changed" })).toBeNull();
    expect(parseVideoReport(null)).toBeNull();
    expect(parseVideoReport({ type: "video_report", videos: [1] })).toBeNull();
    expect(
      parseVideoReport({
        type: "video_report",
        visible: true,
        viewportArea: 100,
        videos: [{ playing: true, visibleArea: "big" }],
      })
    ).toEqual(
      report(
        [{ playing: true, loop: false, visibleArea: 0, fullscreen: false, pictureInPicture: false }],
        100
      )
    );
  });
});
