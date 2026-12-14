// Test-only MV3 service worker standing in for `background.ts`.
// Speaks the exact extension UI contract (`killjoy/mode`, `killjoy/standalone`,
// `killjoy/api`, `killjoy/watch`, and `get_popup_state` in service mode) against
// deterministic local-API fixtures so `e2e-ui.mjs` and `store-shots.mjs` can
// exercise every screen, mode, and block-page way through without external
// network calls.

const DAY_MS = 24 * 60 * 60 * 1000;
const HOUR_MS = 60 * 60 * 1000;
const MIN_MS = 60 * 1000;

// Fixed local-day anchor so screenshots and DayLine look consistent:
// today at 15:40 local time.
function makeAnchorNow() {
  const d = new Date();
  d.setHours(15, 40, 0, 0);
  return d.getTime();
}

function startOfLocalDay(ts) {
  const d = new Date(ts);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

const watchPorts = new Set();

function broadcastWatch(msg) {
  for (const port of watchPorts) {
    try {
      port.postMessage(msg);
    } catch {
      watchPorts.delete(port);
    }
  }
}

let state = buildPreset("device");

function buildPreset(preset) {
  const now = makeAnchorNow();
  const dayStart = startOfLocalDay(now);
  const hour = (h, m = 0) => dayStart + h * HOUR_MS + m * MIN_MS;

  const isService = preset === "service" || preset === "service_offline";
  const isNone = preset === "none";
  const isStandalone = preset === "standalone";
  const isRevoked = preset === "revoked";
  const isSyncError = preset === "sync_error";

  const mode = isNone ? "none" : isService ? "service" : "device";
  const offline = preset === "service_offline";

  const deviceId = "c_browser_01";
  const phoneId = "c_phone_01";
  const laptopId = "c_laptop_01";
  const personId = "p_self";
  const partnerId = "p_alex";
  const accountId = "a_killjoy_01";

  const status = {
    version: "0.2.0",
    model_version: 1,
    device: deviceId,
    device_name: "Chrome on Linux",
    person: personId,
    capabilities: {
      platform: "browser",
      observe: ["foreground", "domain", "section", "video"],
      enforce: ["block", "hide_section", "wait", "intent", "inform"],
    },
    zone: Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC",
    now,
    clock_offset_ms: 0,
    ...(isStandalone || isNone
      ? {}
      : {
          account: {
            account: accountId,
            relay: "https://relay.killjoy.day",
            connected: !isSyncError && !isRevoked,
            last_heard: isSyncError ? now - 45 * MIN_MS : now - 5_000,
            ...(isRevoked ? { revoked: true } : {}),
          },
        }),
    outbox: isSyncError ? 3 : 0,
    dropped: 0,
    rejected: 0,
    ...(isSyncError ? { relay_error: "Could not reach relay" } : {}),
    clock: {
      ahead_ms: 0,
      corrected: !isStandalone && !isNone,
      measured_at: now - 30_000,
    },
  };

  const rules = [
    {
      rule: {
        id: "r_social_limit",
        kind: "block",
        owner: personId,
        subject: personId,
        name: "Social daily limit",
        target: { any: [{ category: "social" }] },
        when: {
          aggregate: {
            source: "target_seconds",
            window: "day",
            scope: "shared",
            cmp: "over",
            value: 2700,
          },
        },
        action: [{ do: "block" }],
        retire: { delay_ms: 24 * HOUR_MS },
      },
      event: "e_rule_social",
      sender: deviceId,
      received: dayStart - 5 * DAY_MS,
      in_force: true,
      in_force_until: dayStart + DAY_MS,
      progress: {
        value: 2940,
        limit: 2700,
        shared: true,
        by_device: [
          { device: deviceId, name: "Chrome on Linux", this_device: true, value: 1860 },
          { device: phoneId, name: "Pixel 9", this_device: false, value: 1080 },
        ],
      },
      way_through: {
        way: {
          how: { kind: "ask", wait_minutes: 0 },
          opens_minutes: 10,
          cap: { count: 3, per: "day" },
        },
        used: 1,
      },
    },
    {
      rule: {
        id: "r_video_limit",
        kind: "block",
        owner: personId,
        subject: personId,
        name: "Video cap",
        target: { any: [{ category: "video" }] },
        when: {
          aggregate: {
            source: "target_seconds",
            window: "day",
            scope: "shared",
            cmp: "over",
            value: 3600,
          },
        },
        action: [{ do: "block" }],
        retire: { delay_ms: 12 * HOUR_MS },
      },
      event: "e_rule_video",
      sender: phoneId,
      received: dayStart - 10 * DAY_MS,
      in_force: false,
      progress: {
        value: 2460,
        limit: 3600,
        shared: true,
        by_device: [
          { device: deviceId, name: "Chrome on Linux", this_device: true, value: 1560 },
          { device: phoneId, name: "Pixel 9", this_device: false, value: 900 },
        ],
      },
      way_through: {
        way: {
          how: { kind: "earn", categories: ["reading"], minutes: 20 },
          opens_minutes: 15,
        },
        earned_seconds: 900,
      },
    },
    {
      rule: {
        id: "r_news_ask",
        kind: "block",
        owner: personId,
        subject: personId,
        name: "News during work",
        target: { any: [{ category: "news" }, { domain: "news.ycombinator.com" }] },
        when: {
          schedule: { days: [1, 2, 3, 4, 5], start: 9 * 60, end: 17 * 60 },
        },
        action: [{ do: "block" }],
      },
      event: "e_rule_news",
      sender: deviceId,
      received: dayStart - 3 * DAY_MS,
      in_force: true,
      in_force_until: hour(17, 0),
      way_through: {
        way: {
          how: { kind: "ask", wait_minutes: 5 },
          opens_minutes: 15,
          cap: { count: 2, per: "day" },
        },
        used: 0,
      },
    },
    {
      rule: {
        id: "r_gaming_approval",
        kind: "block",
        owner: personId,
        subject: personId,
        name: "Gaming lock",
        target: { any: [{ category: "games" }, { domain: "twitch.tv" }] },
        when: "always",
        action: [{ do: "block" }],
        retire: { approver: partnerId },
      },
      event: "e_rule_gaming",
      sender: deviceId,
      received: dayStart - 12 * DAY_MS,
      in_force: true,
      in_force_until: dayStart + DAY_MS,
      way_through: {
        way: {
          how: {
            kind: "approval",
            approver: { kind: "person", person: partnerId },
            condition: "After dinner and dishes are done",
          },
          opens_minutes: 30,
          cap: { count: 1, per: "day" },
        },
        used: 0,
        approver_valid: true,
      },
    },
    {
      rule: {
        id: "r_earn_block",
        kind: "block",
        owner: personId,
        subject: personId,
        name: "YouTube after reading",
        target: { any: [{ service: "youtube" }, { domain: "youtube.com" }] },
        when: "always",
        action: [{ do: "block" }],
      },
      event: "e_rule_earn",
      sender: deviceId,
      received: dayStart - 7 * DAY_MS,
      in_force: true,
      in_force_until: dayStart + DAY_MS,
      way_through: {
        way: {
          how: { kind: "earn", categories: ["reading"], minutes: 20 },
          opens_minutes: 20,
        },
        earned_seconds: 840,
      },
    },
    {
      rule: {
        id: "r_night_bedtime",
        kind: "block",
        owner: personId,
        subject: personId,
        name: "Wind down",
        target: { any: [{ category: "social" }, { category: "video" }] },
        when: {
          schedule: { days: [0, 1, 2, 3, 4, 5, 6], start: 22 * 60 + 30, end: 7 * 60 },
        },
        action: [{ do: "block" }],
      },
      event: "e_rule_bedtime",
      sender: phoneId,
      received: dayStart - 20 * DAY_MS,
      in_force: false,
      next_start: hour(22, 30),
    },
    {
      rule: {
        id: "r_shorts_hide",
        kind: "block",
        owner: personId,
        subject: personId,
        name: "No Shorts",
        target: { any: [{ section: { service: "youtube", section: "shorts" } }] },
        when: "always",
        action: [{ do: "hide_section" }, { do: "block" }],
      },
      event: "e_rule_shorts",
      sender: deviceId,
      received: dayStart - 14 * DAY_MS,
      in_force: true,
    },
    {
      rule: {
        id: "r_wait_friction",
        kind: "block",
        owner: personId,
        subject: personId,
        name: "Pause before Reddit",
        target: { any: [{ domain: "old.reddit.com" }] },
        when: "always",
        action: [{ do: "wait", seconds: 2 }],
      },
      event: "e_rule_wait",
      sender: deviceId,
      received: dayStart - 2 * DAY_MS,
      in_force: true,
    },
    {
      rule: {
        id: "r_intent_friction",
        kind: "block",
        owner: personId,
        subject: personId,
        name: "State why you are here",
        target: { any: [{ domain: "x.com" }] },
        when: "always",
        action: [{ do: "intent" }],
      },
      event: "e_rule_intent",
      sender: deviceId,
      received: dayStart - 2 * DAY_MS,
      in_force: true,
    },
  ];

  const todayIntervals = [
    {
      event: "ev_u1",
      device: deviceId,
      start: hour(8, 30),
      end: hour(9, 15),
      seconds: 2700,
      domain: "github.com",
      service: "github",
      category: "work",
      basis: "active",
    },
    {
      event: "ev_u2",
      device: deviceId,
      start: hour(9, 30),
      end: hour(10, 5),
      seconds: 2100,
      domain: "docs.rs",
      category: "reading",
      basis: "active",
    },
    {
      event: "ev_u3",
      device: deviceId,
      start: hour(11, 10),
      end: hour(11, 41),
      seconds: 1860,
      domain: "reddit.com",
      service: "reddit",
      category: "social",
      basis: "active",
    },
    {
      event: "ev_u4",
      device: phoneId,
      start: hour(12, 15),
      end: hour(12, 33),
      seconds: 1080,
      app: "com.instagram.android",
      service: "instagram",
      category: "social",
      basis: "active",
    },
    {
      event: "ev_u5",
      device: deviceId,
      start: hour(13, 5),
      end: hour(13, 31),
      seconds: 1560,
      domain: "youtube.com",
      service: "youtube",
      category: "video",
      basis: "video",
    },
    {
      event: "ev_u6",
      device: phoneId,
      start: hour(14, 0),
      end: hour(14, 15),
      seconds: 900,
      app: "com.google.android.youtube",
      service: "youtube",
      category: "video",
      basis: "video",
    },
    {
      event: "ev_u7",
      device: deviceId,
      start: hour(14, 40),
      end: hour(15, 10),
      seconds: 1800,
      domain: "linear.app",
      category: "work",
      basis: "active",
    },
  ];

  // Add past 6 days of intervals so WeekBars has a full 7-day story.
  const pastDayTotals = [
    { daysAgo: 6, work: 3600, social: 2100, video: 2400 },
    { daysAgo: 5, work: 4200, social: 1500, video: 1800 },
    { daysAgo: 4, work: 2400, social: 3200, video: 2900 },
    { daysAgo: 3, work: 3900, social: 1800, video: 1200 },
    { daysAgo: 2, work: 3300, social: 2400, video: 2100 },
    { daysAgo: 1, work: 4500, social: 1900, video: 2500 },
  ];
  const allIntervals = [...todayIntervals];
  for (const d of pastDayTotals) {
    const base = dayStart - d.daysAgo * DAY_MS;
    allIntervals.push(
      {
        event: `ev_d${d.daysAgo}_w`,
        device: deviceId,
        start: base + 9 * HOUR_MS,
        end: base + 9 * HOUR_MS + d.work * 1000,
        seconds: d.work,
        domain: "github.com",
        service: "github",
        category: "work",
        basis: "active",
      },
      {
        event: `ev_d${d.daysAgo}_s`,
        device: phoneId,
        start: base + 12 * HOUR_MS,
        end: base + 12 * HOUR_MS + d.social * 1000,
        seconds: d.social,
        service: "reddit",
        domain: "reddit.com",
        category: "social",
        basis: "active",
      },
      {
        event: `ev_d${d.daysAgo}_v`,
        device: deviceId,
        start: base + 19 * HOUR_MS,
        end: base + 19 * HOUR_MS + d.video * 1000,
        seconds: d.video,
        service: "youtube",
        domain: "youtube.com",
        category: "video",
        basis: "video",
      },
    );
  }

  const devices = [
    {
      id: deviceId,
      kind: "device",
      name: "Chrome on Linux",
      person: personId,
      this_device: true,
      valid: !isRevoked,
      last_heartbeat: now - 15_000,
      capabilities: status.capabilities,
      grant: {
        read: ["summary", "rules", "state", "detail"],
        write: ["summary", "rules", "state", "detail"],
        rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
        issue: true,
      },
    },
    {
      id: phoneId,
      kind: "device",
      name: "Pixel 9",
      person: personId,
      this_device: false,
      valid: true,
      last_heartbeat: now - 3 * MIN_MS,
      capabilities: {
        platform: "android",
        observe: ["foreground", "app", "place"],
        enforce: ["block", "lock_out", "grayscale"],
      },
    },
    {
      id: laptopId,
      kind: "device",
      name: "ThinkPad",
      person: personId,
      this_device: false,
      valid: true,
      last_heartbeat: now - 25 * MIN_MS,
      capabilities: {
        platform: "linux",
        observe: ["foreground", "domain"],
        enforce: ["block", "lock_out"],
      },
    },
    {
      id: "c_partner_phone",
      kind: "device",
      name: "Alex’s phone",
      person: partnerId,
      this_device: false,
      valid: true,
      last_heartbeat: now - 12 * MIN_MS,
    },
  ];

  const places = [
    {
      name: "Office",
      inside: true,
      rule_count: 1,
      zones: [
        { zone: { kind: "wifi", ssid: "Studio-5G" }, matched: true, added_at: dayStart - 30 * DAY_MS },
        {
          zone: { kind: "circle", lat: -37.8136, lon: 144.9631, radius_m: 150 },
          matched: false,
          added_at: dayStart - 30 * DAY_MS,
        },
      ],
    },
    {
      name: "Home",
      inside: false,
      rule_count: 1,
      zones: [
        { zone: { kind: "wifi", ssid: "HomeNet" }, matched: false, added_at: dayStart - 60 * DAY_MS },
      ],
    },
  ];

  const proposals = [
    {
      event: "e_prop_01",
      sender: "c_partner_phone",
      sender_name: "Alex’s phone",
      sender_kind: "device",
      time: now - 20 * MIN_MS,
      received: now - 20 * MIN_MS,
      retire: "r_video_limit",
      reason: "Movie night tonight",
    },
  ];

  const events = [
    {
      id: "ev_log_1",
      stream: "s_rules",
      stream_class: "rules",
      sender: deviceId,
      seq: 12,
      received: dayStart - 2 * DAY_MS,
      type: "core/rule",
      time: dayStart - 2 * DAY_MS,
      data: { id: "r_social_limit", name: "Social daily limit" },
      trusted: true,
    },
    {
      id: "ev_log_2",
      stream: "s_state",
      stream_class: "state",
      sender: deviceId,
      seq: 44,
      received: hour(13, 45),
      type: "core/attestation",
      time: hour(13, 45),
      data: { kind: "pass", subject: "r_social_limit" },
      trusted: true,
    },
  ];

  return {
    preset,
    mode,
    service_dashboard: isService ? "http://127.0.0.1:47310/?token=demo-service-token" : undefined,
    offline,
    now,
    status,
    rules,
    intervals: allIntervals,
    devices,
    places,
    proposals,
    unlockRequests: [],
    releases: { missing: [], releases: [] },
    events,
    mappings: [],
    accountSignIn: {
      has_account: !isNone && !isStandalone,
      signed_in: !isNone && !isStandalone,
      keeper: !isNone && !isStandalone ? deviceId : undefined,
      can_attach: isStandalone,
      accounts_url: "https://accounts.killjoy.day",
      link: undefined,
    },
    pairing: null,
    nextId: 1,
  };
}

function summarizeUsage(from, to, groupBy) {
  const inRange = state.intervals.filter((i) => i.end > from && i.start < to);
  const buckets = new Map();
  let total = 0;
  for (const iv of inRange) {
    const start = Math.max(iv.start, from);
    const end = Math.min(iv.end, to);
    const secs = Math.max(0, Math.round((end - start) / 1000));
    if (secs <= 0) continue;
    total += secs;
    let key = null;
    if (groupBy === "category") key = iv.category ?? null;
    else if (groupBy === "service") key = iv.service ?? null;
    else if (groupBy === "domain") key = iv.domain ?? null;
    else if (groupBy === "app") key = iv.app ?? null;
    else if (groupBy === "section") key = iv.section ?? null;
    else if (groupBy === "device") key = iv.device ?? null;
    buckets.set(key, (buckets.get(key) ?? 0) + secs);
  }
  const groups = Array.from(buckets.entries())
    .map(([key, seconds]) => ({
      key,
      ...(groupBy === "device"
        ? { name: state.devices.find((d) => d.id === key)?.name ?? key ?? undefined }
        : {}),
      seconds,
    }))
    .sort((a, b) => b.seconds - a.seconds);
  return { from, to, group_by: groupBy, groups, total_seconds: total };
}

function matchTarget(target, domain) {
  if (!domain) return false;
  const host = domain.toLowerCase();
  const matchesOne = (m) => {
    if (m.domain) return host === m.domain || host.endsWith(`.${m.domain}`);
    if (m.service) return host.includes(m.service);
    if (m.category === "social") return /(reddit|instagram|tiktok|twitter|x)\.com$/.test(host);
    if (m.category === "video") return /(youtube|vimeo|twitch)\.(com|tv)$/.test(host);
    if (m.category === "news") return /(news\.ycombinator|nytimes|bbc|theguardian)/.test(host);
    if (m.category === "games") return /(twitch\.tv|steampowered\.com)/.test(host);
    return false;
  };
  if (target.any) return target.any.some(matchesOne);
  if (target.all_except) return !target.all_except.some(matchesOne);
  return false;
}

function decideForDomain(domain) {
  const restrictions = [];
  let allowed = true;
  for (const rs of state.rules) {
    if (!rs.in_force || rs.lifted || rs.retired) continue;
    if (matchTarget(rs.rule.target, domain)) {
      const action = rs.rule.action ?? [{ do: "block" }];
      restrictions.push({ rule: rs.rule.id, action });
      if (action.some((a) => a.do === "block" || a.do === "lock_out")) {
        allowed = false;
      }
    }
  }
  const host = (domain || "").toLowerCase();
  const category = /(reddit|instagram|x)\.com$/.test(host)
    ? "social"
    : /(youtube|twitch)\.(com|tv)$/.test(host)
      ? "video"
      : /news\.ycombinator/.test(host)
        ? "news"
        : null;
  const service = host.includes("reddit")
    ? "reddit"
    : host.includes("youtube")
      ? "youtube"
      : host.includes("twitch")
        ? "twitch"
        : null;
  return {
    allowed,
    activity: {
      app: null,
      domain: domain || null,
      service,
      category,
      section: null,
      local: null,
    },
    restrictions,
  };
}

function handleApi(method, rawPath, body) {
  if (state.offline) {
    return { status: 502, body: { error: { code: "unavailable", message: "The Killjoy service isn’t running." } } };
  }

  const normalized = rawPath.startsWith("/v1/")
    ? rawPath.slice(3)
    : rawPath === "/v1"
      ? "/"
      : rawPath;
  const url = new URL(normalized, "http://killjoy.local");
  const pathname = url.pathname;
  const q = url.searchParams;

  if (state.partial && ["/decide", "/usage/summary", "/rules"].includes(pathname)) {
    return { status: 503, body: { error: { code: "unavailable", message: "Busy" } } };
  }

  // Status
  if (method === "GET" && pathname === "/status") {
    return { status: 200, body: state.status };
  }

  // Account sign-in & link
  if (method === "GET" && pathname === "/account/status") {
    return { status: 200, body: state.accountSignIn };
  }
  if (method === "POST" && pathname === "/account/link/start") {
    const id = `link_${state.nextId++}`;
    const purpose = body?.purpose === "attach" ? "attach" : "join";
    const sameDevice = typeof body?.return === "string" && body.return.length > 0;
    const check_code = sameDevice ? undefined : "482-917";
    // Counted from the real clock, not the 15:40 anchor: the page compares it with the real time.
    const expires_at = Date.now() + 10 * MIN_MS;
    // Stay on the extension origin so E2E never makes an external request.
    const linkUrl = chrome.runtime.getURL(
      check_code ? `app.html#sign-in-check=${check_code}` : `app.html#sign-in-tab=${id}`,
    );
    const waiting = {
      state: "waiting",
      id,
      url: linkUrl,
      ...(check_code ? { check_code } : {}),
      purpose,
      expires_at,
    };
    state.accountSignIn = { ...state.accountSignIn, link: waiting };
    return {
      status: 200,
      body: { id, url: linkUrl, ...(check_code ? { check_code } : {}), purpose, expires_at },
    };
  }
  if (method === "POST" && pathname === "/account/link/complete") {
    if (!state.accountSignIn.link || state.accountSignIn.link.state !== "waiting") {
      return { status: 404, body: { error: { code: "not_found", message: "No active link" } } };
    }
    state.accountSignIn = {
      ...state.accountSignIn,
      has_account: true,
      signed_in: true,
      link: {
        state: "done",
        purpose: state.accountSignIn.link.purpose,
        account: state.status.account?.account ?? "a_standin",
        person: state.status.person,
      },
    };
    return { status: 200, body: {} };
  }
  if (method === "GET" && pathname === "/account/link") {
    if (!state.accountSignIn.link) {
      return { status: 404, body: { error: { code: "not_found", message: "No active link" } } };
    }
    return { status: 200, body: state.accountSignIn.link };
  }
  if (method === "POST" && pathname === "/account/link/cancel") {
    const id = state.accountSignIn.link?.id ?? "link_0";
    state.accountSignIn = { ...state.accountSignIn, link: { state: "cancelled" } };
    return { status: 200, body: { id } };
  }
  if (method === "POST" && pathname === "/account/detach") {
    state.accountSignIn = { ...state.accountSignIn, signed_in: false, can_attach: true, link: undefined };
    return { status: 200, body: { revoked: [] } };
  }

  // Pairing
  if (method === "POST" && pathname === "/pairing/start") {
    const code = "KILL729K";
    const expires_at = Date.now() + 10 * MIN_MS;
    state.pairing = { state: "waiting", code, expires_at };
    return { status: 200, body: { code, expires_at } };
  }
  if (method === "POST" && pathname === "/pairing/join") {
    const code = String(body?.code || "JOIN4412").toUpperCase();
    const expires_at = Date.now() + 10 * MIN_MS;
    state.pairing = { state: "waiting", code, expires_at };
    return { status: 200, body: { code, expires_at } };
  }
  if (method === "GET" && pathname === "/pairing") {
    if (!state.pairing) {
      return { status: 404, body: { error: { code: "not_found", message: "No pairing" } } };
    }
    return { status: 200, body: state.pairing };
  }
  if (method === "POST" && pathname === "/pairing/cancel") {
    const code = state.pairing?.code ?? "KILL729K";
    state.pairing = null;
    return { status: 200, body: { code, withdrawn: true } };
  }
  if (method === "POST" && pathname === "/pairing/inspect") {
    return { status: 200, body: { client: "c_new_01", name: "iPad", kind: "device" } };
  }
  if (method === "POST" && pathname === "/pairing/accept") {
    return { status: 200, body: { device: "c_new_01", name: "iPad", kind: "device" } };
  }
  if (method === "POST" && pathname === "/persons/invite") {
    return { status: 200, body: { code: "PERS8821", expires_at: Date.now() + 10 * MIN_MS } };
  }
  if (method === "POST" && pathname === "/persons/admit") {
    return { status: 200, body: { device: "c_person_02", name: "Sam’s phone", kind: "device" } };
  }

  // Clock
  if (method === "POST" && pathname === "/clock/relay") {
    state.status.clock = {
      ...state.status.clock,
      corrected: Boolean(body?.relay),
      ...(body?.relay ? { time_relay: body.relay } : { time_relay: undefined }),
    };
    return { status: 200, body: state.status.clock };
  }

  // Devices & releases
  if (method === "GET" && pathname === "/devices") {
    return { status: 200, body: { devices: state.devices } };
  }
  if (method === "GET" && pathname === "/releases") {
    return { status: 200, body: state.releases };
  }

  // Usage
  if (method === "GET" && pathname === "/usage/summary") {
    const from = Number(q.get("from") ?? startOfLocalDay(state.now));
    const to = Number(q.get("to") ?? state.now);
    const groupBy = q.get("group_by") || "category";
    return { status: 200, body: summarizeUsage(from, to, groupBy) };
  }
  if (method === "GET" && pathname === "/usage/detail") {
    const from = Number(q.get("from") ?? startOfLocalDay(state.now));
    const to = Number(q.get("to") ?? state.now);
    const limit = Number(q.get("limit") ?? 1000);
    const filtered = state.intervals
      .filter((i) => i.end > from && i.start < to)
      .filter((i) => (!q.get("category") || i.category === q.get("category")))
      .filter((i) => (!q.get("service") || i.service === q.get("service")))
      .filter((i) => (!q.get("domain") || i.domain === q.get("domain")))
      .filter((i) => (!q.get("app") || i.app === q.get("app")))
      .filter((i) => (!q.get("device") || i.device === q.get("device")))
      .slice(-limit);
    return { status: 200, body: { intervals: filtered } };
  }

  // Events
  if (method === "GET" && pathname === "/events") {
    return { status: 200, body: { events: state.events } };
  }
  if (method === "POST" && pathname === "/events") {
    const id = `ev_custom_${state.nextId++}`;
    const ev = {
      id,
      stream: "s_state",
      stream_class: "state",
      sender: state.status.device,
      received: state.now,
      type: body?.type ?? "core/note",
      time: body?.time ?? state.now,
      data: body?.data ?? {},
      trusted: true,
    };
    state.events.push(ev);
    broadcastWatch({ kind: "event", event: ev });
    return { status: 200, body: { event: id } };
  }

  // Rules
  if (method === "GET" && pathname === "/rules") {
    return { status: 200, body: { rules: state.rules } };
  }
  if (method === "POST" && pathname === "/rules") {
    const id = body?.id || `r_new_${state.nextId++}`;
    const rule = {
      id,
      kind: body?.kind ?? "block",
      owner: body?.owner ?? state.status.person,
      subject: body?.subject ?? state.status.person,
      name: body?.name ?? "New rule",
      target: body?.target ?? { any: [{ domain: "example.com" }] },
      when: body?.when ?? "always",
      action: body?.action ?? [{ do: "block" }],
      ...(body?.retire ? { retire: body.retire } : {}),
      ...(body?.unless ? { unless: body.unless } : {}),
    };
    const eventId = `e_rule_${state.nextId++}`;
    state.rules.unshift({
      rule,
      event: eventId,
      sender: state.status.device,
      received: state.now,
      in_force: true,
      in_force_until: body?.when?.between?.to ?? state.now + 30 * MIN_MS,
    });
    broadcastWatch({ kind: "rules" });
    return { status: 200, body: { rule, event: eventId } };
  }
  if (method === "POST" && pathname === "/rules/from-template") {
    const id = `r_tpl_${state.nextId++}`;
    const rule = {
      id,
      kind: "block",
      owner: state.status.person,
      subject: state.status.person,
      name: body?.name || "Focus session",
      target: body?.target || { any: [{ category: "social" }] },
      when: "always",
      action: [{ do: "block" }],
    };
    const eventId = `e_tpl_${state.nextId++}`;
    state.rules.unshift({
      rule,
      event: eventId,
      sender: state.status.device,
      received: state.now,
      in_force: true,
      in_force_until: state.now + (body?.minutes ?? 25) * MIN_MS,
    });
    broadcastWatch({ kind: "rules" });
    return { status: 200, body: { rule, event: eventId } };
  }

  // Rule detail endpoints
  const explainMatch = pathname.match(/^\/rules\/([^/]+)\/explain$/);
  if (method === "GET" && explainMatch) {
    const id = decodeURIComponent(explainMatch[1]);
    const rs = state.rules.find((r) => r.rule.id === id);
    if (!rs) return { status: 404, body: { error: { code: "not_found", message: "No such rule" } } };
    const dayStart = startOfLocalDay(state.now);
    const aggs = rs.progress
      ? [
          {
            index: 0,
            source: "target_seconds",
            limit: rs.progress.limit,
            window_start: dayStart,
            window_end: dayStart + DAY_MS,
            value: rs.progress.value,
            own: rs.progress.by_device?.find((d) => d.this_device)?.value ?? rs.progress.value,
            contributions: rs.progress.by_device,
            counted: state.intervals
              .filter((i) => i.start >= dayStart && matchTarget(rs.rule.target, i.domain || i.service))
              .map((i) => ({
                event: i.event,
                device: i.device,
                start: i.start,
                end: i.end,
                basis: i.basis,
                domain: i.domain,
                service: i.service,
                category: i.category,
                app: i.app,
              })),
          },
        ]
      : [];
    return { status: 200, body: { rule: id, at: state.now, aggregates: aggs } };
  }

  const retireMatch = pathname.match(/^\/rules\/([^/]+)\/retire$/);
  if (method === "POST" && retireMatch) {
    const id = decodeURIComponent(retireMatch[1]);
    const rs = state.rules.find((r) => r.rule.id === id);
    if (!rs) return { status: 404, body: { error: { code: "not_found", message: "No such rule" } } };
    const event = `e_ret_${state.nextId++}`;
    const delay = rs.rule.retire?.delay_ms ?? 0;
    const at = delay > 0 ? state.now + delay : state.now;
    if (delay > 0 || rs.rule.retire?.approver) {
      rs.retiring = [{ event, requested: state.now, at, needs_approval: Boolean(rs.rule.retire?.approver) }];
    } else {
      rs.retired = state.now;
      rs.in_force = false;
    }
    broadcastWatch({ kind: "rules" });
    return { status: 200, body: { event, at, needs_approval: Boolean(rs.rule.retire?.approver) } };
  }

  const wayMatch = pathname.match(/^\/rules\/([^/]+)\/way$/);
  if (method === "POST" && wayMatch) {
    const id = decodeURIComponent(wayMatch[1]);
    const rs = state.rules.find((r) => r.rule.id === id);
    if (!rs || !rs.way_through) {
      return { status: 404, body: { error: { code: "not_found", message: "No way through" } } };
    }
    const use = body?.use;
    const wt = rs.way_through;
    const opensMs = (wt.way.opens_minutes ?? 10) * MIN_MS;
    if (use === "pass" || use === "claim") {
      wt.used = (wt.used ?? 0) + 1;
      rs.lifted = true;
      rs.lifted_until = state.now + opensMs;
      broadcastWatch({ kind: "rules" });
      return { status: 200, body: { event: `e_way_${state.nextId++}`, way: wt } };
    }
    if (use === "ask") {
      const waitMs = (wt.way.how.wait_minutes ?? 5) * MIN_MS;
      wt.opens_at = state.now + waitMs;
      broadcastWatch({ kind: "rules" });
      return { status: 200, body: { event: `e_way_${state.nextId++}`, way: wt } };
    }
    return { status: 400, body: { error: { code: "bad_request", message: "Unknown way use" } } };
  }

  const unlockReqMatch = pathname.match(/^\/rules\/([^/]+)\/unlock-requests$/);
  if (method === "POST" && unlockReqMatch) {
    const id = decodeURIComponent(unlockReqMatch[1]);
    const rs = state.rules.find((r) => r.rule.id === id);
    if (!rs || !rs.way_through || rs.way_through.way.how.kind !== "approval") {
      return { status: 400, body: { error: { code: "bad_request", message: "No approval way" } } };
    }
    const evId = `e_ureq_${state.nextId++}`;
    const expires_at = state.now + 30 * MIN_MS;
    const reqView = {
      event: evId,
      rule: rs.rule.id,
      rule_name: rs.rule.name ?? rs.rule.id,
      target_summary: "games, twitch.tv",
      requester: state.status.person,
      requester_device: state.status.device,
      requester_device_name: state.status.device_name,
      approver: rs.way_through.way.how.approver,
      approver_name: "Alex",
      approver_valid: true,
      condition: rs.way_through.way.how.condition,
      opens_minutes: rs.way_through.way.opens_minutes,
      cap: rs.way_through.way.cap,
      used: rs.way_through.used ?? 0,
      ...(body?.note ? { note: body.note } : {}),
      requested_at: state.now,
      received: state.now,
      expires_at,
      status: "open",
      can_answer: false,
    };
    rs.way_through.open_request = reqView;
    state.unlockRequests.unshift(reqView);
    broadcastWatch({ kind: "rules" });
    return { status: 200, body: { event: evId, expires_at, way: rs.way_through } };
  }

  if (method === "GET" && pathname === "/unlock-requests") {
    let list = state.unlockRequests;
    if (q.get("rule")) list = list.filter((r) => r.rule === q.get("rule"));
    if (q.get("status")) list = list.filter((r) => r.status === q.get("status"));
    if (q.get("for_me") === "true") list = list.filter((r) => r.can_answer);
    return { status: 200, body: { requests: list } };
  }

  const answerUnlockMatch = pathname.match(/^\/unlock-requests\/([^/]+)\/answer$/);
  if (method === "POST" && answerUnlockMatch) {
    const evId = decodeURIComponent(answerUnlockMatch[1]);
    const req = state.unlockRequests.find((r) => r.event === evId);
    if (!req) return { status: 404, body: { error: { code: "not_found", message: "No request" } } };
    const decision = body?.decision === "decline" ? "decline" : "grant";
    req.status = decision === "grant" ? "granted" : "declined";
    req.answer = {
      event: `e_uans_${state.nextId++}`,
      by: "c_partner_phone",
      by_name: "Alex’s phone",
      decision,
      ...(body?.note ? { note: body.note } : {}),
      received: state.now,
    };
    const rs = state.rules.find((r) => r.rule.id === req.rule);
    let lifted_until;
    if (rs?.way_through) {
      rs.way_through.open_request = undefined;
      rs.way_through.last_answer = req.answer;
      if (decision === "grant") {
        lifted_until = state.now + (rs.way_through.way.opens_minutes ?? 30) * MIN_MS;
        rs.lifted = true;
        rs.lifted_until = lifted_until;
      }
    }
    broadcastWatch({ kind: "rules" });
    return { status: 200, body: { event: req.answer.event, request: evId, decision, lifted_until } };
  }

  // Places & context
  if (method === "GET" && pathname === "/places") {
    return { status: 200, body: { places: state.places } };
  }
  if (method === "POST" && pathname === "/places") {
    const { op, name, zone } = body ?? {};
    let existing = state.places.find((p) => p.name === name);
    if (op === "add") {
      if (!existing) {
        existing = { name, inside: false, rule_count: 0, zones: [] };
        state.places.push(existing);
      }
      existing.zones.push({ zone, matched: false, added_at: state.now });
    } else if (op === "remove" && existing) {
      existing.zones = existing.zones.filter((z) => JSON.stringify(z.zone) !== JSON.stringify(zone));
    }
    broadcastWatch({ kind: "rules" });
    return { status: 200, body: { event: `e_place_${state.nextId++}` } };
  }
  if (method === "GET" && pathname === "/context") {
    return {
      status: 200,
      body: {
        entries: [{ key: "wifi", value: "Studio-5G", observed_at: state.now - 10_000 }],
        locations: [],
        inside_places: state.places.filter((p) => p.inside).map((p) => p.name),
        needs_location: false,
      },
    };
  }

  // Decide
  if (method === "GET" && pathname === "/decide") {
    return { status: 200, body: decideForDomain(q.get("domain") || "") };
  }

  // Mappings
  if (method === "POST" && pathname === "/mappings") {
    state.mappings.push(body);
    return { status: 200, body: { event: `e_map_${state.nextId++}` } };
  }

  // Proposals
  if (method === "GET" && pathname === "/proposals") {
    return { status: 200, body: { proposals: state.proposals } };
  }
  const acceptPropMatch = pathname.match(/^\/proposals\/([^/]+)\/accept$/);
  if (method === "POST" && acceptPropMatch) {
    const id = decodeURIComponent(acceptPropMatch[1]);
    state.proposals = state.proposals.filter((p) => p.event !== id);
    broadcastWatch({ kind: "rules" });
    return { status: 200, body: { proposal: id, event: `e_pacc_${state.nextId++}` } };
  }
  const declinePropMatch = pathname.match(/^\/proposals\/([^/]+)\/decline$/);
  if (method === "POST" && declinePropMatch) {
    const id = decodeURIComponent(declinePropMatch[1]);
    state.proposals = state.proposals.filter((p) => p.event !== id);
    broadcastWatch({ kind: "rules" });
    return { status: 200, body: { event: `e_pdec_${state.nextId++}` } };
  }

  return { status: 404, body: { error: { code: "not_found", message: `Unknown route ${method} ${pathname}` } } };
}

function handleTestControl(msg) {
  switch (msg.action) {
    case "reset": {
      state = buildPreset(msg.preset || "device");
      state.partial = !!msg.partial;
      broadcastWatch({ kind: "rules" });
      return { ok: true, mode: state.mode };
    }
    case "complete_link": {
      state.mode = "device";
      state.status.account = {
        account: "a_killjoy_01",
        relay: "https://relay.killjoy.day",
        connected: true,
        last_heard: state.now,
      };
      state.accountSignIn = {
        ...state.accountSignIn,
        has_account: true,
        signed_in: true,
        keeper: state.status.device,
        can_attach: false,
        link: {
          state: "done",
          purpose: state.accountSignIn.link?.purpose ?? "join",
          account: "a_killjoy_01",
          person: state.status.person,
          keeper: state.status.device,
        },
      };
      broadcastWatch({ kind: "rules" });
      return { ok: true };
    }
    case "complete_pairing": {
      state.mode = "device";
      state.status.account = {
        account: "a_killjoy_01",
        relay: "https://relay.killjoy.day",
        connected: true,
        last_heard: state.now,
      };
      state.pairing = { state: "done", account: "a_killjoy_01", person: state.status.person };
      broadcastWatch({ kind: "rules" });
      return { ok: true };
    }
    case "grant_unlock": {
      const ruleId = msg.rule;
      const req = state.unlockRequests.find((r) => r.rule === ruleId && r.status === "open");
      if (!req) return { ok: false, error: "no open request" };
      handleApi("POST", `/v1/unlock-requests/${encodeURIComponent(req.event)}/answer`, {
        decision: "grant",
        note: msg.note || "Go ahead",
      });
      return { ok: true };
    }
    case "advance_ask": {
      const rs = state.rules.find((r) => r.rule.id === msg.rule);
      if (rs && rs.way_through) {
        rs.way_through.opens_at = undefined;
        rs.lifted = true;
        rs.lifted_until = state.now + (rs.way_through.way.opens_minutes ?? 15) * MIN_MS;
        broadcastWatch({ kind: "rules" });
        return { ok: true };
      }
      return { ok: false };
    }
    case "set_earned": {
      const rs = state.rules.find((r) => r.rule.id === msg.rule);
      if (rs && rs.way_through) {
        rs.way_through.earned_seconds = Number(msg.seconds ?? 0);
        broadcastWatch({ kind: "rules" });
        return { ok: true };
      }
      return { ok: false };
    }
    default:
      return { ok: false, error: `unknown action ${msg.action}` };
  }
}

globalThis.__killjoyTestControl = handleTestControl;

chrome.runtime.onConnect.addListener((port) => {
  if (port.name !== "killjoy/watch") return;
  watchPorts.add(port);
  port.onDisconnect.addListener(() => watchPorts.delete(port));
});

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (!message || typeof message !== "object") return false;

  if (message.type === "recheck_blocked_tab" && _sender.tab) {
    const params = new URL(_sender.tab.url).searchParams;
    const rule = state.rules.find(r => r.rule.id === params.get("rule"));
    if (rule?.lifted && params.has("url")) {
      void chrome.tabs.update(_sender.tab.id, { url: params.get("url") });
    }
    sendResponse({ lifted: Boolean(rule?.lifted) });
    return false;
  }

  if (message.type === "killjoy/mode") {
    sendResponse({
      mode: state.mode,
      ...(state.service_dashboard ? { service_dashboard: state.service_dashboard } : {}),
      ...(state.replaced_device ? { replaced_device: state.replaced_device } : {}),
    });
    return false;
  }

  if (message.type === "killjoy/standalone") {
    if (state.mode === "service") {
      sendResponse({
        ok: false,
        mode: "service",
        error: "Desktop Killjoy service is active on this machine.",
      });
      return false;
    }
    state = buildPreset("standalone");
    broadcastWatch({ kind: "rules" });
    sendResponse({ ok: true, mode: state.mode });
    return false;
  }

  if (message.type === "get_popup_state") {
    const todayTotal = summarizeUsage(
      startOfLocalDay(state.now),
      state.now + 60_000,
      "category",
    ).total_seconds;
    sendResponse({
      connection: state.offline ? "service_unavailable" : "connected",
      connectionMessage: state.offline
        ? "The Killjoy service isn’t running."
        : "Connected to Killjoy service",
      browser: "chromium",
      incognitoAllowed: true,
      currentDomain: null,
      currentService: null,
      currentSection: null,
      todaySeconds: state.offline ? null : todayTotal,
      serviceVersion: state.status.version,
      deviceName: state.status.device_name,
      signedIn: true,
      accountUrl: state.service_dashboard ?? null,
      rules: [],
    });
    return false;
  }

  if (message.type === "open_account") {
    sendResponse({ ok: Boolean(state.service_dashboard && !state.offline) });
    return false;
  }

  if (message.type === "killjoy/api") {
    const resp = handleApi(message.method || "GET", message.path || "/", message.body);
    sendResponse(resp);
    return false;
  }

  if (message.type === "killjoy/test_control") {
    sendResponse(handleTestControl(message));
    return false;
  }

  if (message.type === "submit_intent" || message.type === "friction_passed") {
    const rs = state.rules.find((r) => r.rule.id === message.rule);
    if (rs) {
      rs.lifted = true;
      rs.lifted_until = state.now + 15 * MIN_MS;
      broadcastWatch({ kind: "rules" });
    }
    sendResponse({ ok: true });
    return false;
  }

  return false;
});
