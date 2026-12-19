"use strict";

const $ = (selector) => document.querySelector(selector);
const REFRESH_MS = 5 * 60 * 1000;
// Items per topic per request. The first screen asks for one page; scrolling to the end of
// a group silently fetches that group's next page. ALL starts every topic with fewer items,
// which halves its first response.
const PAGE_LIMIT = 12;
const ALL_PAGE_LIMIT = 6;
// Delay before a failed page request is retried, still without any visible message.
const PAGE_RETRY_MS = 8000;
const FETCH_TIMEOUT_MS = 20_000;
// Browsers with scroll anchoring keep the viewport still when cards are inserted above it;
// elsewhere the scroll position is corrected by hand.
const NATIVE_SCROLL_ANCHORING = typeof CSS !== "undefined" && CSS.supports?.("overflow-anchor", "auto") === true;
// Set at login beside the HttpOnly session cookie. It only chooses which feed the page asks
// for first; the server authorizes that request as usual.
const ROLE_COOKIE = "news_role";
// Keep the simple timeline bounded to the archive window exposed by the API.
const DAYS_LIMIT = 366;
const PRELOAD_MARGIN = "0px 0px 70% 0px";
const INSIGHT_ID = "insight";
// 收藏: the reader's bookmarks, which /api/me/bookmarks answers in a digest's shape.
const SAVED_ID = "saved";
// The page's title as the server wrote it in the page's language; the XAI daily names itself.
const TITLE = document.title;
// The photograph gallery: rows of photographs at their own ratio, opened in a lightbox that
// plays faster than the travel viewer, since there is nothing to read beside a photograph.
const PHOTO_TOPIC = "w";
const PHOTO_DWELL = 6000;
// Travelers' postcards in packed columns, with a map of recent destinations (travel.js).
const TRAVEL_TOPIC = "travel";
// Fashion stories are picture cards like 𝑷's, framed upright.
const FASHION_TOPIC = "fashion";
// Topics whose stories are pictures, shown as picture cards.
const FUN_TOPIC = "fun";
const CARD_TOPICS = new Set(["p", FASHION_TOPIC, "creations", FUN_TOPIC]);
// Fashion photographs stand upright, and 趣图's pictures show whole.
const CARD_SHAPES = new Map([[FASHION_TOPIC, "fashion-card"], [FUN_TOPIC, "fun-card"]]);
// When the reader last came, for the NEW marks. Private browsing and full storage must not break
// the page: without a stored visit nothing is new.
let lastVisit = 0;
try { lastVisit = Number(localStorage.getItem("news.lastVisit")); } catch { /* No storage. */ }
try { localStorage.setItem("news.lastVisit", String(Date.now())); } catch { /* No room. */ }

const TEXT = {
  zh: {
    locale: "zh-CN", articles: "分享", research: "调研", commentary: "解说", people: "时代", tracker: "追踪", reviews: "评测", worth: "精选", today: "今天", top: "重要",
    fresh: "NEW", failed: "加载失败", retry: "重试",
    moreFeatured: (n) => `展开其余 ${n} 篇`, lessFeatured: "收起精选",
    empty: "这一天还没有内容", latest: "查看最近有内容的一天",
    personalEmpty: "还没有可阅读的内容", manageTopics: "管理我的主题",
    savedSearch: "搜索收藏", savedNone: "收藏里没有找到",
    required: "必备", preferred: "加分", fullSummary: "完整摘要",
    skills: "技能趋势", skill: "技能", recentWeek: "近 7 天", priorWeek: "前 7 天",
    sample: (n) => `${n} 个岗位`, sampleNote: "只统计已标注技能的公开岗位，同一岗位的同一技能只计一次。",
    savedEmpty: "还没有收藏。点新闻卡片上的书签，把值得再看的留在这里。", savedSignedOut: "登录后查看收藏；在这台设备上标过的，登录后一并存进来。", signIn: "登录",
    insightEmpty: "XAI 日报将在今日生成后显示。", insightLabel: "XAI 日报",
    hotspots: "今日热点", gossip: "AI 圈热议", references: "参考来源", archive: "资料图", changes: "趋势分析", figures: "今日数字", watchSignals: "后续观察", coverSource: "原文",
    outlook: "机会与风险", angle: "看点", outlookKinds: { opportunity: "机会", employment: "就业", risk: "风险", action: "行动" }, sources: "来源",
    items: (n) => `${n} 条`, photos: (n) => `${n} 张`,
    close: "关闭", previous: "上一张", next: "下一张", play: "播放", pause: "暂停",
    publish: "公开", unpublish: "取消公开",
  },
  en: {
    locale: "en", articles: "𝑨𝒓𝒕𝒊𝒄𝒍𝒆𝒔", research: "𝑹𝒆𝒔𝒆𝒂𝒓𝒄𝒉", commentary: "𝑬𝒙𝒑𝒍𝒂𝒊𝒏𝒆𝒅", people: "𝑷𝒆𝒐𝒑𝒍𝒆", tracker: "𝑻𝒓𝒂𝒄𝒌𝒆𝒓", reviews: "𝑹𝒆𝒗𝒊𝒆𝒘𝒔", worth: "Featured", today: "Today", top: "Top",
    fresh: "NEW", failed: "Failed to load", retry: "Retry",
    moreFeatured: (n) => `Show ${n} more`, lessFeatured: "Show fewer",
    empty: "Nothing collected for this day yet", latest: "Go to the latest day with content",
    personalEmpty: "Nothing to read yet", manageTopics: "Manage my topics",
    savedSearch: "Search saved", savedNone: "Nothing saved matches",
    required: "Required", preferred: "Preferred", fullSummary: "Full summary",
    skills: "Skill trends", skill: "Skill", recentWeek: "Last 7 days", priorWeek: "Prior 7 days",
    sample: (n) => `${n} ${n === 1 ? "job" : "jobs"}`, sampleNote: "Each skill counts once per public job with skill data.",
    savedEmpty: "Nothing saved yet. The bookmark on a story keeps it here.", savedSignedOut: "Sign in to see what you saved; stories marked on this device are kept once you do.", signIn: "Sign in",
    insightEmpty: "XAI Daily will appear after today's edition is generated.", insightLabel: "XAI Daily",
    hotspots: "Today’s headlines", gossip: "AI buzz", references: "References", archive: "Archive photo", changes: "Trend analysis", figures: "By the numbers", watchSignals: "Signals ahead", coverSource: "Source",
    outlook: "Opportunities & risks", angle: "Why it matters", outlookKinds: { opportunity: "Opportunity", employment: "Jobs", risk: "Risk", action: "Action" }, sources: "Sources",
    items: (n) => `${n} ${n === 1 ? "item" : "items"}`, photos: (n) => `${n} ${n === 1 ? "photo" : "photos"}`,
    close: "Close", previous: "Previous", next: "Next", play: "Play", pause: "Pause",
    publish: "Publish", unpublish: "Unpublish",
  },
};

const initial = new URLSearchParams(location.search);
const state = {
  lang: initial.get("lang") === "en" ? "en" : "zh",
  topic: initial.get("topic") || "",
  day: initial.get("day") || "",
  // What 收藏 is searched for.
  q: initial.get("q") || "",
  topics: [],
  days: [],
  archiveError: false,
  // One digest per loaded day; navigation/reload starts a fresh, bounded timeline.
  timeline: [],
  insightEtag: null,
  worthEtag: null,
  worthExpanded: false,
  personal: false,
  historyLoading: false,
  historyError: false,
  historyDone: false,
  // Items first collected after the previous visit get a NEW mark.
  lastVisit: lastVisit || Date.now(),
};

const el = {
  tabs: $(".tabs"), lang: $(".tools [hreflang]"), saved: $(".saved-link"),
  shell: $(".shell"), status: $("#status"), worth: $("#worth"), digest: $("#digest"), loadMore: $("#loadMore"),
};
const t = () => TEXT[state.lang];
// Sentinels at the end of groups with more items on the server, and the group each belongs to.
const groupTargets = new WeakMap();
const groupObserver = new IntersectionObserver(
  (entries) => entries.forEach((entry) => entry.isIntersecting && loadMoreItems(entry.target)),
  { rootMargin: PRELOAD_MARGIN },
);
let activeLoadController = null;
let travelMap = null;

document.addEventListener("DOMContentLoaded", init);

// Catalogue sections have server-rendered pages for their topics; each names its reviews and
// posts on X in its own words.
const CATALOG = {
  culture: {
    topics: ["movie", "music", "game", "book"],
    roles: { zh: { review: "评论", share: "大家说" }, en: { review: "Review", share: "On X" } },
  },
  gadgets: {
    topics: ["eink", "ai-hardware", "robots", "digital"],
    roles: { zh: { review: "评测", share: "分享" }, en: { review: "Review", share: "Shared" } },
  },
};
const sectionOf = (id) => Object.keys(CATALOG).find((section) => CATALOG[section].topics.includes(id));
// Topics with their own server-rendered page instead of a news feed, where an old link to one
// of them here goes. 分享 (articles) and 调研 (research) are not topics but have such pages too.
const PAGE_TOPICS = ["reads", "llm", "articles", "research", ...Object.keys(CATALOG), ...Object.values(CATALOG).flatMap((section) => section.topics)];
const topicPage = (id) => `/${sectionOf(id) ? `${sectionOf(id)}/${id}` : id}${state.lang === "en" ? "?lang=en" : ""}`;

async function init() {
  if (PAGE_TOPICS.includes(state.topic)) {
    location.replace(topicPage(state.topic));
    return;
  }
  // Tabs are links; one to another topic of this page switches in place.
  el.tabs.addEventListener("click", (event) => {
    const tab = event.target.closest(".tab");
    const topic = tab && tabTopic(tab);
    if (typeof topic !== "string" || event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    navigate({ topic, day: "" });
  });
  window.addEventListener("popstate", () => {
    const params = new URLSearchParams(location.search);
    state.topic = params.get("topic") || "";
    state.day = state.topic === INSIGHT_ID ? "" : params.get("day") || "";
    state.q = params.get("q") || "";
    renderTabs();
    load();
  });
  // A refresh redraws today's cards, so it waits while a photograph viewer walks them and
  // while the reader is below the first screen, where the redraw would move the page.
  setInterval(() => {
    if (document.visibilityState === "visible" && !state.day
      && window.scrollY < window.innerHeight
      && !document.body.classList.contains("dialog-open")) load(true);
  }, REFRESH_MS);
  PublicPage.init({ canSwipe: (target) => Boolean(target.closest("#worth, #digest"))
    || (!el.digest.childElementCount && !target.closest("a")) });
  setupInfiniteScroll();

  // Everything the first screen needs leaves in one round trip: the role cookie replaces the
  // old `/api/me` probe, and the tabs come with the page.
  state.personal = viewerRole() === "user";
  renderTabs();
  await load();
}

async function fetchJson(path, { signal, withEtag = false } = {}) {
  const privatePath = path.startsWith("/api/");
  const controller = new AbortController();
  let timedOut = false;
  const timer = window.setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, FETCH_TIMEOUT_MS);
  const abort = () => controller.abort();
  if (signal) {
    if (signal.aborted) controller.abort();
    else signal.addEventListener("abort", abort, { once: true });
  }
  try {
    const response = await fetch(path, {
      credentials: "same-origin",
      cache: privatePath ? "no-store" : "default",
      headers: { Accept: "application/json" },
      signal: controller.signal,
    });
    if (!response.ok) {
      const error = new Error(`HTTP ${response.status}`);
      error.status = response.status;
      throw error;
    }
    const data = await response.json();
    return withEtag ? { data, etag: response.headers.get("ETag") } : data;
  } catch (error) {
    if (timedOut) {
      const timeout = new Error("Request timed out");
      timeout.name = "TimeoutError";
      throw timeout;
    }
    throw error;
  } finally {
    window.clearTimeout(timer);
    signal?.removeEventListener("abort", abort);
  }
}

function startLoad() {
  activeLoadController?.abort();
  activeLoadController = new AbortController();
  return activeLoadController;
}

// The role cookie is the only hint about the session that the public page reads. Anonymous
// readers therefore never touch a private endpoint, and every request they make is cacheable.
const viewerRole = PublicPage.role;

// The server clears the cookie on logout; this covers a session that expired on its own.
function clearViewerRole() {
  const secure = location.protocol === "https:" ? "; Secure" : "";
  document.cookie = `${ROLE_COOKIE}=; Path=/; Max-Age=0; SameSite=Lax${secure}`;
}

// A signed-in reader's own topics come from /api/me/feed, which the insight path does not
// otherwise call.
async function personalCatalog(signal) {
  try {
    const payload = await fetchJson(`/api/me/feed?limit=1`, { signal });
    return { topics: payload.topics || [], expired: false };
  } catch (error) {
    if (error.name === "AbortError") throw error;
    if ([401, 403].includes(error.status)) return { topics: null, expired: true };
    return { topics: null, expired: false };
  }
}

function search(extra = {}) {
  const params = new URLSearchParams();
  if (state.topic) params.set("topic", state.topic);
  if (state.day) params.set("day", state.day);
  if (state.q && state.topic === SAVED_ID) params.set("q", state.q);
  Object.entries(extra).forEach(([key, value]) => params.set(key, value));
  const query = params.toString();
  return query ? `?${query}` : "";
}

function pageLimit(topic = state.topic) {
  return topic ? PAGE_LIMIT : ALL_PAGE_LIMIT;
}

function catalogPath() {
  const params = new URLSearchParams();
  if (state.topic) params.set("topic", state.topic);
  params.set("limit", String(DAYS_LIMIT));
  return PublicPage.readPath(`/days?${params}`);
}

// History and group continuations need only the digest. Only topics the account's
// catalogue explicitly marks public can use the shared cache.
function pagePath(day, topic = state.topic, after) {
  if (topic === SAVED_ID) return `/api/me/bookmarks?${new URLSearchParams({ after, q: state.q })}`;
  const params = new URLSearchParams();
  if (topic) params.set("topic", topic);
  params.set("day", day);
  params.set("limit", String(pageLimit(topic)));
  if (after) params.set("after", after);
  if (state.personal && !state.topics.some((entry) => entry.id === topic && entry.own === false)) {
    params.set("compact", "true");
    return `/api/me/feed?${params}`;
  }
  return PublicPage.readPath(`/digest?${params}`);
}

// A background refresh trusts the server's feed revision. An unchanged group keeps its
// already loaded pages; a changed group starts a fresh page sequence and sheds stale cards.
function refreshGroups(fresh, current) {
  const known = new Map((current.topics || []).map((group) => [group.id, group]));
  const topics = (fresh.topics || []).map((group) => {
    const previous = known.get(group.id);
    if (!previous || previous.revision !== group.revision) return group;
    return { ...group, items: previous.items, next: previous.next };
  });
  return { ...fresh, topics };
}

function digestGroupsChanged(next, previous) {
  const groups = next || [];
  const oldGroups = previous || [];
  if (groups.length !== oldGroups.length) return true;
  return groups.some((group, index) => {
    const old = oldGroups[index];
    return group.id !== old.id
      || group.revision !== old.revision
      || group.total !== old.total
      || group.next !== old.next;
  });
}

// Adds one page to a group and moves its cursor on. Ids are checked because an item
// unpinned between two requests comes back once more further down.
function appendPage(group, page) {
  const seen = new Set(group.items.map((item) => item.id));
  const added = page.items.filter((item) => !seen.has(item.id));
  group.items.push(...added);
  group.next = page.next || null;
  group.total = page.total;
  return added;
}

function clearDigest() {
  groupObserver.disconnect();
  el.digest.replaceChildren();
  el.shell.classList.add("is-loading");
}

function resetTimeline() {
  state.timeline = [];
  state.days = [];
  state.archiveError = false;
  state.historyLoading = false;
  state.historyError = false;
  state.historyDone = true;
  clearDigest();
  updateHistoryLoader();
  setStatus("");
}

// The archive only controls scrolling to earlier days. It can arrive before the
// first digest or after it has been drawn. A refresh can keep a usable archive.
async function loadArchive(signal) {
  try {
    const archive = await fetchJson(catalogPath(), { signal });
    if (signal.aborted) return;
    state.days = archive.days.map((entry) => entry.day);
    state.archiveError = false;
  } catch (error) {
    if (signal.aborted || error.name === "AbortError") return;
    if (expiredSession(error)) return loadPublic();
    if (state.days.length) return;
    state.archiveError = true;
  }
  if (state.timeline.length) {
    updateHistoryBoundary();
    updateHistoryLoader();
    maybeLoadOlder();
  }
}

function expiredSession(error) {
  return (state.personal || viewerRole() === "admin") && [401, 403].includes(error.status);
}

function loadPublic() {
  clearViewerRole();
  state.personal = false;
  state.topic = "";
  state.day = "";
  state.topics = [];
  history.replaceState({}, "", address());
  renderTabs();
  return load();
}

async function load(silent = false) {
  // 收藏 changes only by its reader's hand, so nothing refreshes it behind them.
  if (state.topic === SAVED_ID && silent) return;
  const { signal } = startLoad();
  loadWorth(signal);
  if (!silent) resetTimeline();
  if (state.topic === INSIGHT_ID) return loadInsight(signal, silent);
  try {
    let digest;
    if (state.topic === SAVED_ID) {
      // Nobody signed in keeps none. What waited in this browser is kept first, and a reader
      // who arrives here brings their own tabs, as on the daily.
      await PublicPage.bookmarksKnown;
      if (signal.aborted) return;
      const [kept, catalog] = await Promise.all([
        viewerRole() ? fetchJson(`/api/me/bookmarks?${new URLSearchParams({ q: state.q })}`, { signal }) : { topics: [] },
        state.personal && !state.topics.length ? personalCatalog(signal) : null,
      ]);
      if (signal.aborted) return;
      if (catalog?.topics) state.topics = catalog.topics;
      digest = kept;
    } else if (state.personal) {
      const payload = await fetchJson(`/api/me/feed${search({ limit: pageLimit() })}`, { signal });
      if (signal.aborted) return;
      digest = payload.digest;
      state.days = payload.days.map((entry) => entry.day);
      state.topics = payload.topics;
    } else {
      const news = fetchJson(PublicPage.readPath(`/digest${search({ limit: pageLimit() })}`), { signal });
      loadArchive(signal);
      digest = await news;
      if (signal.aborted) return;
    }
    const current = state.timeline[0];
    if (silent && current && digest.day === current.day) {
      digest = refreshGroups(digest, current);
    }
    if (state.personal) renderTabs();
    // A background refresh only repaints when something actually changed.
    if (silent
      && digest.day === current?.day
      && JSON.stringify(digest.skill_trends) === JSON.stringify(current?.skill_trends)
      && !digestGroupsChanged(digest.topics, current?.topics)) {
      updateHistoryBoundary();
      setStatus("");
      updateHistoryLoader();
      return;
    }
    // Preserve loaded history only while the latest day stays the same or advances.
    if (silent && current?.day && digest.day >= current.day) {
      if (current.day === digest.day) state.timeline[0] = digest;
      else state.timeline.unshift(digest);
    } else {
      state.timeline = [digest];
      state.historyLoading = false;
    }
    state.historyError = false;
    updateHistoryBoundary();
    setStatus("");
    render(silent, window.scrollY, { latestOnly: silent && current?.day === digest.day });
  } catch (error) {
    if (signal.aborted || error.name === "AbortError") return;
    if (expiredSession(error)) return loadPublic();
    // A link can still contain a topic outside this account's visible catalogue (for
    // example, another user's private topic). Drop that selector instead of leaving the
    // page on a confusing 404.
    if (state.personal && error.status === 404 && state.topic) {
      state.topic = "";
      state.day = "";
      history.replaceState({}, "", address());
      renderTabs();
      await load();
      return;
    }
    if (!silent) setStatus(t().failed);
  }
}

async function loadInsight(signal, silent) {
  if (state.day) {
    state.day = "";
    history.replaceState({}, "", address());
  }
  try {
    const needCatalog = state.personal && !state.topics.length;
    const [{ data: payload, etag }, catalog] = await Promise.all([
      fetchJson("/insight", { signal, withEtag: true }),
      needCatalog ? personalCatalog(signal) : null,
    ]);
    if (signal.aborted) return;
    if (catalog?.expired) {
      clearViewerRole();
      state.personal = false;
      renderTabs();
    } else if (catalog?.topics) {
      state.topics = catalog.topics;
      renderTabs();
    }
    state.historyLoading = false;
    state.historyError = false;
    state.historyDone = true;
    setStatus("");
    if (silent && etag && etag === state.insightEtag) return;
    state.insightEtag = etag;
    renderInsight(payload.insight, silent);
  } catch (error) {
    if (error.name === "AbortError") return;
    if (!signal.aborted && !silent) setStatus(t().failed);
  }
}

function nextTimelineDay() {
  const lastDay = state.timeline[state.timeline.length - 1]?.day;
  if (!lastDay) return state.days[0];
  const index = state.days.indexOf(lastDay);
  if (index >= 0) return state.days[index + 1];
  return state.days.find((day) => day < lastDay);
}

function updateHistoryBoundary() {
  state.historyDone = !nextTimelineDay();
}

async function loadOlder() {
  if (state.historyLoading || state.historyError || state.historyDone || !state.timeline.length) return;
  // The day on screen is finished before the previous one appears: a group the reader
  // scrolled past while it still had pages is completed first, in reading order.
  const pending = el.digest.querySelector(".day-block:last-of-type .group-more");
  if (pending) {
    loadMoreItems(pending);
    return;
  }
  const day = nextTimelineDay();
  if (!day) {
    state.historyDone = true;
    updateHistoryLoader();
    return;
  }
  // A five-minute refresh may replace today's digest while this request is in flight.
  // Keep the request attached to this timeline so a harmless refresh cannot leave
  // the loader stuck in its "loading" state.
  const timeline = state.timeline;
  state.historyLoading = true;
  updateHistoryLoader();
  try {
    const payload = await fetchJson(pagePath(day), { signal: activeLoadController?.signal });
    if (timeline !== state.timeline) return;
    const digest = payload.digest || payload;
    if (!digest?.day || state.timeline.some((entry) => entry.day === digest.day)) {
      state.historyDone = true;
      return;
    }
    state.timeline.push(digest);
    el.digest.append(renderDayBlock(digest, true));
    updateHistoryBoundary();
  } catch (error) {
    if (error.name === "AbortError") return;
    if (timeline === state.timeline) state.historyError = true;
  } finally {
    if (timeline === state.timeline) {
      state.historyLoading = false;
      updateHistoryLoader();
      window.setTimeout(maybeLoadOlder, 0);
    }
  }
}

function maybeLoadOlder() {
  if (state.historyLoading || state.historyError || state.historyDone || !state.timeline.length) return;
  const remaining = document.documentElement.scrollHeight - window.scrollY - window.innerHeight;
  if (remaining < window.innerHeight * .7) loadOlder();
}

function setupInfiniteScroll() {
  new IntersectionObserver(
    (entries) => entries.some((entry) => entry.isIntersecting) && loadOlder(),
    { rootMargin: PRELOAD_MARGIN },
  ).observe(el.loadMore);
}

// An empty element after the last card of a group that has more items on the server.
// Scrolling it into view fetches the next page; there is no button and no label.
function groupSentinel(digest, group) {
  const sentinel = document.createElement("div");
  sentinel.className = "group-more";
  sentinel.setAttribute("aria-hidden", "true");
  groupTargets.set(sentinel, { digest, group, loading: false });
  groupObserver.observe(sentinel);
  return sentinel;
}

// Re-observing reports the current intersection again, so a sentinel that merely moved
// down (or one whose request failed) is re-checked without waiting for a scroll event.
function reobserve(sentinel) {
  groupObserver.unobserve(sentinel);
  groupObserver.observe(sentinel);
}

async function loadMoreItems(sentinel) {
  const target = groupTargets.get(sentinel);
  if (!target || target.loading || !sentinel.isConnected || !target.group.next) return;
  const { digest, group } = target;
  const timeline = state.timeline;
  target.loading = true;
  try {
    const payload = await fetchJson(pagePath(digest.day, group.id, group.next), { signal: activeLoadController?.signal });
    if (timeline !== state.timeline || !sentinel.isConnected) return;
    const page = (payload.digest || payload).topics?.find((entry) => entry.id === group.id);
    const added = page ? appendPage(group, page) : [];
    if (!page) group.next = null;
    insertBefore(sentinel, added.map((item) => renderGroupItem(group, item)));
    if (group.next) {
      target.loading = false;
      reobserve(sentinel);
    } else {
      groupObserver.unobserve(sentinel);
      sentinel.remove();
    }
    window.setTimeout(maybeLoadOlder, 0);
  } catch (error) {
    if (error.name === "AbortError") {
      target.loading = false;
      if (sentinel.isConnected) reobserve(sentinel);
      return;
    }
    window.setTimeout(() => {
      target.loading = false;
      if (sentinel.isConnected) reobserve(sentinel);
    }, PAGE_RETRY_MS);
  }
}

// Cards can land above the viewport when the bottom loader completes a group the reader
// already scrolled past; the page must not jump under them.
function insertBefore(sentinel, nodes) {
  if (!nodes.length) return;
  const before = NATIVE_SCROLL_ANCHORING ? 0 : sentinel.getBoundingClientRect().top;
  sentinel.before(...nodes);
  if (before < 0) window.scrollBy(0, sentinel.getBoundingClientRect().top - before);
}

function updateHistoryLoader() {
  el.loadMore.replaceChildren();
  if (state.archiveError || state.historyError) {
    el.loadMore.append(t().failed, " ", button(t().retry, () => {
      if (state.archiveError) {
        state.archiveError = false;
        updateHistoryLoader();
        return loadArchive(activeLoadController.signal);
      }
      state.historyError = false;
      loadOlder();
    }, "button button-quiet button-small"));
  }
}

function navigate(changes) {
  Object.assign(state, changes);
  history.pushState({}, "", address());
  renderTabs();
  load();
}

// The page's own address, which names its language as every page's does.
function address() {
  return `${location.pathname}${search(state.lang === "en" ? { lang: "en" } : {})}`;
}

function setStatus(message) {
  el.status.replaceChildren();
  if (!message) return;
  el.status.append(message, " ", button(t().retry, () => load(), "button button-secondary button-small"));
}

function renderTabs() {
  // Picture topics fill the window with cards that flow across their days; text, ALL included,
  // keeps the reading column, where a list reads best.
  document.body.classList.toggle("card-topic", CARD_TOPICS.has(state.topic));
  document.body.classList.toggle("w-topic", state.topic === PHOTO_TOPIC);
  document.body.classList.toggle("travel-topic", state.topic === TRAVEL_TOPIC);
  document.body.classList.toggle("fun-topic", state.topic === FUN_TOPIC);
  renderTravelMap();
  document.title = state.topic === INSIGHT_ID ? `𝑵𝒆𝒘𝒔 · ${t().insightLabel}` : TITLE;
  // The bar comes with the page. Its switch opens this address in the other language, as the
  // server writes it (a page cached from before has none), and a signed-in reader's own topics
  // follow the site's tabs.
  const other = new URL(location.href);
  if (state.lang === "en") other.searchParams.delete("lang");
  else other.searchParams.set("lang", "en");
  el.lang?.setAttribute("href", `${other.pathname}${other.search}`);
  el.saved?.setAttribute("aria-current", String(state.topic === SAVED_ID));
  el.tabs.querySelectorAll("[data-own]").forEach((tab) => tab.remove());
  if (state.personal) el.tabs.append(...state.topics.filter((topic) => topic.own).map(ownTab));
  // A tab that opens a page of its own may still name the topic whose feed this is.
  for (const tab of el.tabs.children) {
    if ((tab.dataset.topic ?? tabTopic(tab)) === state.topic) tab.setAttribute("aria-current", "true");
    else tab.removeAttribute("aria-current");
  }
}

// The feed topic a tab opens on this page, or null when it opens a page of its own.
function tabTopic(tab) {
  const url = new URL(tab.href);
  return url.pathname === "/" ? url.searchParams.get("topic") || "" : null;
}

function ownTab(topic) {
  const tab = document.createElement("a");
  tab.className = "tab";
  tab.dataset.own = "";
  tab.href = `/?topic=${encodeURIComponent(topic.id)}${state.lang === "en" ? "&lang=en" : ""}`;
  tab.textContent = name(topic);
  return tab;
}

// The map sits above the travel tab's postcards.
function renderTravelMap() {
  if (state.topic !== TRAVEL_TOPIC) {
    travelMap?.remove();
    travelMap = null;
    return;
  }
  if (travelMap) return;
  travelMap = document.createElement("div");
  travelMap.className = "travel-map-slot";
  travelMap.hidden = true;
  el.digest.before(travelMap);
  TravelUI.map(travelMap);
}

function render(preserveScroll = false, scrollTop = window.scrollY, { latestOnly = false } = {}) {
  if (!state.timeline.length) return;
  el.shell.classList.remove("is-loading");
  if (latestOnly && el.digest.firstElementChild) {
    // History keeps its observers while only the newest day's cards are replaced.
    el.digest.firstElementChild.querySelectorAll(".group-more").forEach((sentinel) => groupObserver.unobserve(sentinel));
    el.digest.firstElementChild.replaceWith(renderDayBlock(state.timeline[0], false));
    updateHistoryLoader();
    window.setTimeout(maybeLoadOlder, 0);
    if (preserveScroll) {
      window.requestAnimationFrame(() => { document.scrollingElement.scrollTop = scrollTop; });
    }
    return;
  }
  // Sentinels of the outgoing blocks must be dropped before the new blocks register theirs.
  groupObserver.disconnect();
  el.digest.replaceChildren(...state.timeline.map((digest, index) => {
    // Keep the latest block compact; dates remain visible on loaded history blocks.
    const showDayHeading = index > 0;
    return renderDayBlock(digest, showDayHeading);
  }));
  updateHistoryLoader();
  if (preserveScroll) {
    // Off-screen blocks settle after the first layout pass; restore after two paints.
    window.requestAnimationFrame(() => window.requestAnimationFrame(() => {
      document.scrollingElement.scrollTop = scrollTop;
    }));
  }
  window.setTimeout(maybeLoadOlder, 0);
}

function renderInsight(insight, preserveScroll = false, scrollTop = window.scrollY) {
  clearDigest();
  updateHistoryLoader();
  if (!insight) {
    const empty = document.createElement("div");
    empty.className = "empty muted";
    empty.textContent = t().insightEmpty;
    el.digest.append(empty);
    el.shell.classList.remove("is-loading");
    return;
  }
  const section = document.createElement("section");
  section.className = "insight";
  const heading = document.createElement("div");
  heading.className = "insight-heading";
  const briefingDate = `${t().insightLabel} · ${formatDay(insight.briefing_day, insight.timezone)}`;
  const title = document.createElement("h2");
  title.textContent = pick(insight, "headline");
  if (!insight.hotspots.length) {
    heading.append(span(briefingDate, "insight-date muted small"));
  }
  heading.append(title);
  section.append(heading);
  const sources = new Map(insight.sources.map((source) => [source.index, source]));
  const trend = pick(insight, "changes");
  if (trend.trim()) {
    const changes = insightChange(trend, relativeTime(insight.generated_at));
    const changeSources = sourceList(insight.changes_source_indexes.map((index) => sources.get(index)).filter(Boolean));
    if (changeSources) changes.append(changeSources);
    section.append(changes);
  }
  if (insight.images.length) section.append(renderInsightGallery(insight.images));
  section.append(...renderInsightStories(t().hotspots, insight.hotspots, sources, { dateText: briefingDate }));
  section.append(...renderInsightFigures(insight.figures, sources));
  section.append(...renderInsightStories(t().gossip, insight.gossip, sources, { gossip: true }));
  section.append(...renderInsightGroup(t().outlook, insight.outlook, sources));
  section.append(...renderInsightGroup(t().watchSignals, insight.watch_signals, sources));
  const references = insightSection(t().references);
  const referenceList = document.createElement("ol");
  referenceList.className = "insight-references";
  const seen = new Set();
  for (const source of [...sources.values(), ...insight.research_sources]) {
    if (seen.has(source.url)) continue;
    seen.add(source.url);
    const link = sourceLink(source.url, pick(source, "title") || source.url);
    if (!link) continue;
    const item = document.createElement("li");
    item.append(link);
    referenceList.append(item);
  }
  if (referenceList.children.length) {
    references.append(referenceList);
    section.append(references);
  }
  el.digest.append(section);
  PublicPage.contents(heading, section.querySelectorAll(".insight-change h3, .insight-group .group-title h2"));
  el.shell.classList.remove("is-loading");
  if (preserveScroll) {
    window.requestAnimationFrame(() => window.requestAnimationFrame(() => {
      document.scrollingElement.scrollTop = scrollTop;
    }));
  }
}

function insightSection(label, dateText = "") {
  const section = document.createElement("section");
  section.className = "group insight-group";
  const heading = document.createElement("div");
  heading.className = "group-title";
  const title = document.createElement("h2");
  title.textContent = label;
  heading.append(title);
  if (dateText) heading.append(span(dateText, "insight-date insight-hotspots-date muted small"));
  section.append(heading);
  return section;
}

function renderInsightStories(label, stories, sources, { gossip = false, dateText = "" } = {}) {
  if (!stories.length) return [];
  const section = insightSection(label, dateText);
  const statuses = state.lang === "en"
    ? { confirmed: "Confirmed", reported: "Reported", unconfirmed: "Unconfirmed", response: "Response", feedback: "User feedback", denied: "Denied" }
    : { confirmed: "已确认", reported: "爆料", unconfirmed: "未证实", response: "当事方回应", feedback: "用户反馈", denied: "已否认" };
  section.append(...stories.map((story, index) => {
    const article = document.createElement("article");
    article.className = "item insight-hotspot";
    const title = document.createElement("h3");
    title.className = "item-title";
    const headline = document.createElement("span");
    if (gossip) headline.append(span(statuses[story.status] || statuses.unconfirmed, "insight-story-status"));
    headline.append(pick(story, "title"));
    title.append(span(String(index + 1).padStart(2, "0"), "insight-story-number"), headline);
    const summary = document.createElement("p");
    summary.className = "item-summary";
    summary.textContent = pick(story, "summary");
    article.append(title, summary);
    if (pick(story, "angle")) {
      const angle = document.createElement("p");
      angle.className = "insight-angle";
      angle.append(span(t().angle, "insight-angle-label"), pick(story, "angle"));
      article.append(angle);
    }
    const links = sourceList(story.source_indexes.map((index) => sources.get(index)).filter(Boolean));
    if (links) article.append(links);
    return article;
  }));
  return [section];
}

function renderInsightGallery(images) {
  const gallery = document.createElement("div");
  gallery.className = `insight-gallery${images.length === 1 ? " is-single" : images.length === 2 ? " is-two" : ""}`;
  gallery.append(...images.map((image, index) => {
    const figure = document.createElement("figure");
    figure.className = "insight-gallery-item";
    const link = sourceLink(image.source_url || image.url, "");
    if (link) {
      link.className = "insight-gallery-media";
      const img = document.createElement("img");
      img.src = image.url;
      img.alt = pick(image, "caption");
      img.loading = index === 0 ? "eager" : "lazy";
      if (index === 0) img.fetchPriority = "high";
      img.decoding = "async";
      img.referrerPolicy = "no-referrer";
      img.addEventListener("error", () => figure.remove(), { once: true });
      link.append(img);
      figure.append(link);
    }
    const caption = document.createElement("figcaption");
    if (pick(image, "title")) caption.append(span(pick(image, "title"), "insight-picture-title"));
    const label = image.archived ? `${t().archive} · ` : "";
    caption.append(span(`${label}${pick(image, "caption")}`, "insight-caption"), span(` · ${image.credit} · `, "muted small"));
    const source = sourceLink(image.source_url, `${t().coverSource} ↗`);
    if (source) caption.append(source);
    figure.append(caption);
    return figure;
  }));
  return gallery;
}

function insightChange(text, meta) {
  const block = document.createElement("div");
  block.className = "insight-change";
  const heading = document.createElement("div");
  heading.className = "insight-change-heading";
  const title = document.createElement("h3");
  title.textContent = t().changes;
  heading.append(title);
  if (meta) heading.append(span(meta, "insight-change-meta muted small"));
  const body = document.createElement("p");
  body.append(insightText(text));
  block.append(heading, body);
  return block;
}

function renderInsightFigures(figures, sources) {
  if (!figures.length) return [];
  const section = insightSection(t().figures);
  section.append(...figures.map((figure) => {
    const article = document.createElement("article");
    article.className = "item insight-figure";
    const body = document.createElement("div");
    const label = document.createElement("p");
    label.className = "item-summary";
    label.textContent = pick(figure, "label");
    body.append(label);
    const links = sourceList(figure.source_indexes.map((index) => sources.get(index)).filter(Boolean));
    if (links) body.append(links);
    article.append(span(pick(figure, "value"), "insight-figure-value"), body);
    return article;
  }));
  return [section];
}

function renderInsightGroup(label, items, sources) {
  if (!items.length) return [];
  const section = insightSection(label);
  section.append(...items.map((item) => insightCard(item, sources)));
  return [section];
}

function insightCard(item, sources) {
  const article = document.createElement("article");
  article.className = "item";
  const title = document.createElement("h3");
  title.className = "item-title";
  if (item.kind) title.append(span(t().outlookKinds[item.kind] || item.kind, "insight-story-status"));
  title.append(pick(item, "title"));
  const summary = document.createElement("p");
  summary.className = "item-summary";
  summary.append(insightText(pick(item, "summary")));
  article.append(title, summary);
  const sourceLinks = sourceList(item.source_indexes.map((index) => sources.get(index)).filter(Boolean));
  if (sourceLinks) article.append(sourceLinks);
  return article;
}

// Some Responses providers put citations in the JSON text as Markdown, including
// already stored briefings. Preserve those references without interpreting HTML.
function insightText(text) {
  const fragment = document.createDocumentFragment();
  const value = text || "";
  const citation = /\[([^\]\n]+)\]\((https?:\/\/(?:[^\s()]+|\([^\s()]*\))+)\)/gu;
  let offset = 0;
  for (const match of value.matchAll(citation)) {
    const link = sourceLink(match[2], match[1]);
    if (!link) continue;
    link.className = "insight-citation";
    fragment.append(value.slice(offset, match.index), link);
    offset = match.index + match[0].length;
  }
  fragment.append(value.slice(offset));
  return fragment;
}

function sourceList(sources) {
  const seen = new Set();
  const repeats = new Map();
  const anchors = sources.map((source) => {
    const link = sourceLink(source.url, "", pick(source, "title"));
    if (!link || seen.has(link.href)) return null;
    seen.add(link.href);
    // Several links from one outlet stay distinguishable: "Reuters ↗ Reuters 2 ↗".
    const name = source.source || hostOf(source.url);
    const count = (repeats.get(name) || 0) + 1;
    repeats.set(name, count);
    link.textContent = `${name}${count > 1 ? ` ${count}` : ""} ↗`;
    return link;
  }).filter(Boolean);
  if (!anchors.length) return null;
  const list = document.createElement("div");
  list.className = "insight-sources";
  list.append(span(t().sources, "muted small"), ...anchors);
  return list;
}

// Only ALL's latest day shows 精选. Like the daily, an unchanged response keeps its DOM.
const worthWide = window.matchMedia("(min-width: 76rem)");

async function loadWorth(signal) {
  if (state.topic || state.day) {
    el.worth.hidden = true;
    return;
  }
  try {
    const { data, etag } = await fetchJson("/articles/worth.json", { signal, withEtag: true });
    if (signal.aborted) return;
    if (!etag || etag !== state.worthEtag) renderWorth(data);
    state.worthEtag = etag;
    el.worth.hidden = !data.articles.length;
  } catch { /* The feed reads the same without it. */ }
}

// The name, among the page's words, of the list each kind of article is on.
const WORTH_LISTS = { share: "articles", question: "research", film: "commentary", person: "people", event: "tracker", product: "reviews" };

function worthLink(text, path) {
  const href = state.lang === "en" ? `${path}?lang=en` : path;
  return Object.assign(document.createElement("a"), { textContent: text, href });
}

function renderWorth({ articles, commentary }) {
  const heading = document.createElement("div");
  heading.className = "group-title";
  const title = document.createElement("h2");
  title.textContent = t().worth;
  const lists = document.createElement("p");
  lists.className = "muted small";
  lists.append(worthLink(t().articles, "/articles"), " · ", worthLink(t().research, "/research"));
  // 解说's list is open while 影视 is.
  if (commentary) lists.append(" · ", worthLink(t().commentary, "/culture/commentary"));
  lists.append(" · ", worthLink(t().people, "/people"), " · ", worthLink(t().tracker, "/tracker"), " · ", worthLink(t().reviews, "/gadgets/reviews"));
  heading.append(title, lists);
  const cards = document.createElement("div");
  cards.className = "worth-cards";
  cards.id = "worthCards";
  const more = button("", (event) => {
    const firstNew = cards.childElementCount;
    state.worthExpanded = !state.worthExpanded;
    update();
    if (!state.worthExpanded) more.scrollIntoView({ block: "nearest", behavior: "instant" });
    else if (!event.detail) cards.children[firstNew]?.querySelector(".item-title a").focus();
  }, "worth-more");
  more.setAttribute("aria-controls", cards.id);

  // Only create visible cards, so an unopened selection never requests its covers.
  function update() {
    const limit = worthWide.matches ? 6 : 4;
    const count = state.worthExpanded ? articles.length : Math.min(limit, articles.length);
    while (cards.childElementCount > count) cards.lastElementChild.remove();
    for (let i = cards.childElementCount; i < count; i++) cards.append(worthCard(articles[i]));
    more.hidden = articles.length <= limit;
    if (more.hidden) return;
    more.setAttribute("aria-expanded", String(state.worthExpanded));
    more.textContent = state.worthExpanded ? t().lessFeatured : t().moreFeatured(articles.length - limit);
  }
  worthWide.onchange = update;
  update();
  el.worth.replaceChildren(heading, cards, more);
}

function worthCard(article) {
  const link = worthLink(article.title, `/articles/${article.id}`);
  const card = document.createElement("article");
  card.className = "worth-card";
  if (article.cover) {
    const media = Object.assign(document.createElement("a"), { className: "image-news-media", href: link.href, tabIndex: -1 });
    media.setAttribute("aria-hidden", "true");
    media.append(Object.assign(new Image(article.width || undefined, article.height || undefined), {
      alt: "", loading: "lazy", decoding: "async", referrerPolicy: "no-referrer", src: article.cover,
    }));
    card.append(media);
  }
  const meta = document.createElement("p");
  meta.className = "item-meta";
  meta.textContent = t()[WORTH_LISTS[article.kind]];
  if (article.views > 0) {
    const views = document.createElement("span");
    views.className = "read-views";
    views.innerHTML = EYE;
    views.append(String(article.views));
    meta.append(" · ", views);
  }
  const name = document.createElement("h3");
  name.className = "item-title";
  name.append(link);
  card.append(meta, name);
  if (!article.cover) card.append(Object.assign(document.createElement("p"), { className: "item-summary", textContent: article.excerpt }));
  return card;
}

// The read counter's eye, as the server-rendered lists draw it.
const EYE = '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z"/><circle cx="12" cy="12" r="3"/></svg>';

function renderDayBlock(digest, showDayHeading = true) {
  const block = document.createElement("section");
  block.className = "day-block";
  block.classList.toggle("day-heading-hidden", !showDayHeading);
  if (showDayHeading && digest.day) {
    const divider = document.createElement("div");
    divider.className = "day-divider";
    const title = document.createElement("h2");
    title.textContent = formatDay(digest.day, digest.timezone);
    divider.append(title);
    block.append(divider);
  }
  if (state.topic === SAVED_ID && viewerRole()) block.append(savedSearch());
  if (!showDayHeading && digest.skill_trends) block.append(skillTrends(digest.skill_trends));
  if (!totalItems(digest)) {
    block.append(emptyState(digest.topics || [], digest.day));
    return block;
  }
  block.append(...renderGroups(digest));
  if (!state.topic && !showDayHeading) {
    const titles = [...block.querySelectorAll(".group-title h2")];
    if (titles.length > 1) {
      const jump = document.createElement("select");
      jump.className = "group-jump";
      const label = state.lang === "en" ? "Jump to section" : "跳至栏目";
      jump.setAttribute("aria-label", label);
      jump.add(new Option(label, ""));
      titles.forEach((title, index) => jump.add(new Option(title.textContent, index)));
      jump.addEventListener("change", () => {
        const target = titles[jump.value];
        if (!target) return;
        jump.selectedIndex = 0;
        PublicPage.jumpTo(target);
      });
      titles[0].after(jump);
    }
  }
  return block;
}

// 收藏's search box: its words go into the address, so a search can be gone back from.
function savedSearch() {
  const form = document.createElement("form");
  form.className = "saved-search";
  form.role = "search";
  const input = Object.assign(document.createElement("input"), {
    type: "search", value: state.q, maxLength: 40, placeholder: t().savedSearch, enterKeyHint: "search",
  });
  input.setAttribute("aria-label", t().savedSearch);
  form.append(input);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    navigate({ q: input.value.trim() });
  });
  return form;
}

function renderGroups(digest) {
  const groups = digest.topics || [];
  const visible = groups.filter((group) => (group.items || []).length);
  const single = visible.length === 1;
  return visible.map((group) => {
    const section = document.createElement("section");
    section.className = "group";
    // Picture cards tile under their heading; text stays a list.
    section.classList.toggle("image-news-group", CARD_TOPICS.has(group.id) || Boolean(sectionOf(group.id)));
    section.classList.toggle("fashion-group", group.id === FASHION_TOPIC);
    section.classList.toggle("photo-group", group.id === PHOTO_TOPIC);
    section.classList.toggle("catalog-book-group", group.id === "book");
    section.classList.toggle("postcard-group", group.id === TRAVEL_TOPIC);
    if (!single) {
      const heading = document.createElement("div");
      heading.className = "group-title";
      const title = document.createElement("h2");
      title.textContent = name(group);
      const count = document.createElement("p");
      count.className = "muted small";
      count.textContent = group.id === PHOTO_TOPIC ? t().photos(group.total) : t().items(group.total);
      heading.append(title, count);
      section.append(heading);
    }
    // Postcards and 趣图's pictures pack in a grid of their own, below the group's heading.
    const packed = group.id === TRAVEL_TOPIC || group.id === FUN_TOPIC;
    const cards = packed ? document.createElement("div") : section;
    if (packed) {
      cards.className = "postcards";
      section.append(cards);
    }
    cards.append(...(group.items || []).map((item) => renderGroupItem(group, item)));
    if (group.next) cards.append(groupSentinel(digest, group));
    return section;
  });
}

function renderGroupItem(group, item) {
  if (group.id === PHOTO_TOPIC) return photoCard(item);
  if (group.id === TRAVEL_TOPIC) return TravelUI.postcard(item, { when: relativeTime(item.first_seen_at) });
  const section = sectionOf(group.id);
  if (section) {
    const article = imageNewsCard(item);
    article.classList.add("catalog-card", `catalog-${group.id}`);
    const role = CATALOG[section].roles[state.lang === "en" ? "en" : "zh"][item.catalog?.role];
    if (role) article.querySelector(".item-meta").prepend(span(role, "badge catalog-role"));
    const body = document.createElement("div");
    body.className = "catalog-card-body";
    for (const child of [...article.children]) {
      if (!child.classList.contains("image-news-media")) body.append(child);
    }
    if (item.catalog?.path) {
      const link = document.createElement("a");
      link.className = "catalog-work-link";
      link.href = `${item.catalog.path}${state.lang === "en" ? "?lang=en" : ""}`;
      link.textContent = `${state.lang === "en" ? "Explore " : "了解 "}${pick(item.catalog, "name")} →`;
      body.append(link);
    }
    article.append(body);
    return article;
  }
  if (CARD_SHAPES.has(group.id)) {
    const article = imageNewsCard(item);
    article.classList.add(CARD_SHAPES.get(group.id));
    return group.id === FUN_TOPIC ? TravelUI.pack(article) : article;
  }
  return CARD_TOPICS.has(group.id) ? imageNewsCard(item) : card(item, group.id === "reads");
}

// Photographs of one row share a height; each keeps its own ratio, so none is cropped.
const photoItems = new WeakMap();
let lightbox = null;

function photoCard(item) {
  const figure = document.createElement("figure");
  figure.className = "photo";
  const { url = "", width, height } = item.image || {};
  figure.style.setProperty("--ratio", String(width > 0 && height > 0 ? width / height : 0.75));
  const link = document.createElement("a");
  link.className = "photo-media";
  link.href = item.url;
  link.target = "_blank";
  link.rel = "noopener noreferrer";
  const image = document.createElement("img");
  image.src = url;
  image.alt = pick(item.image || {}, "caption") || pick(item, "title");
  image.loading = "lazy";
  image.decoding = "async";
  image.referrerPolicy = "no-referrer";
  // A photograph the file server no longer keeps hides its card; the lightbox steps over it.
  image.addEventListener("error", () => { figure.hidden = true; }, { once: true });
  link.append(image);
  // A plain click opens the lightbox; modified clicks still open the post.
  link.addEventListener("click", (event) => {
    if (event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    openLightbox(figure);
  });
  figure.append(link);
  if ([...(item.tags || []), ...(item.tags_en || [])].includes("AI")) figure.append(span("AI", "photo-badge"));
  if (viewerRole() === "admin") figure.append(publishButton("photo-publish", () => item));
  const caption = document.createElement("figcaption");
  caption.className = "photo-caption";
  caption.append(span(pick(item, "title"), "photo-title"), span(photoCredit(item), "photo-credit"));
  figure.append(caption);
  photoItems.set(figure, item);
  return figure;
}

const photoCredit = (item) => item.image?.credit || item.source || hostOf(item.url);

function openLightbox(figure) {
  lightbox ||= createLightbox();
  lightbox.ui.open();
  showPhoto(figure);
}

function createLightbox() {
  const figure = document.createElement("figure");
  figure.className = "viewer-stage";
  const image = document.createElement("img");
  const caption = document.createElement("figcaption");
  caption.className = "viewer-caption";
  figure.append(image, caption);
  const ui = PublicPage.viewer({
    className: "is-solo",
    frame: figure,
    image,
    root: el.digest,
    step: stepPhoto,
    neighbor: neighborPhoto,
    ahead: () => photoItems.get(neighborPhoto(1))?.image?.url,
    names: () => ({ play: t().play, pause: t().pause, close: t().close, previous: t().previous, next: t().next }),
    dwell: PHOTO_DWELL,
  });
  const box = { ui, image, caption, item: null, publish: null };
  if (viewerRole() === "admin") {
    box.publish = publishButton("viewer-button viewer-publish", () => box.item);
    figure.append(box.publish);
  }
  return box;
}

// The photograph `offset` places from the open one. The lightbox remembers it by id: a
// background refresh draws new cards.
function neighborPhoto(offset) {
  const photos = [...el.digest.querySelectorAll(".photo")];
  let index = photos.findIndex((figure) => photoItems.get(figure)?.id === lightbox.item?.id);
  if (index < 0) return null;
  do index += offset; while (photos[index]?.hidden);
  return photos[index] || null;
}

function stepPhoto(offset) {
  const target = neighborPhoto(offset);
  if (target) showPhoto(target);
  return target;
}

function showPhoto(figure) {
  const item = photoItems.get(figure);
  if (!item) return;
  const { image, caption, ui, publish } = lightbox;
  lightbox.item = item;
  if (publish) paintPublished(publish, item);
  image.src = item.image?.url || "";
  image.alt = figure.querySelector("img")?.alt || "";
  caption.replaceChildren(span(pick(item, "title"), "viewer-caption-title"));
  const source = sourceLink(item.url, `${photoCredit(item)} ↗`);
  if (source) caption.append(source);
  ui.shown(figure);
}

// An administrator's switch on 𝑾's cards and in its lightbox: a ❤️ publishes the photograph,
// a second click withdraws it.
const HEART = '<svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true"><path d="M12 20.2s-7.6-4.6-9.4-9.4C1.4 7.6 3.5 4.2 7 4.2c2.1 0 3.7 1.1 5 2.9 1.3-1.8 2.9-2.9 5-2.9 3.5 0 5.6 3.4 4.4 6.6-1.8 4.8-9.4 9.4-9.4 9.4Z"/></svg>';
const publishing = new Set();

function publishButton(className, target) {
  const node = document.createElement("button");
  node.type = "button";
  node.className = `publish-button ${className}`;
  node.innerHTML = HEART;
  // A press acts on the photograph it began on; if the lightbox moved on meanwhile, nothing
  // changes.
  let pressed = null;
  node.addEventListener("pointerdown", () => { pressed = target(); });
  node.addEventListener("click", (event) => {
    const item = target();
    if (item && (!event.detail || item.id === pressed?.id)) void togglePublished(item);
    pressed = null;
    // After a pointer click, Space plays the viewer or scrolls the page again instead of
    // pressing the switch a second time.
    if (event.detail) {
      const dialog = node.closest("dialog");
      if (dialog) dialog.focus();
      else node.blur();
    }
  });
  const item = target();
  if (item) paintPublished(node, item);
  return node;
}

// The name stays; the pressed state tells whether readers see the photograph, the tooltip
// what a click does.
function paintPublished(node, item) {
  const published = !item.hidden;
  node.dataset.item = item.id;
  node.setAttribute("aria-label", t().publish);
  node.setAttribute("aria-pressed", String(published));
  node.title = published ? t().unpublish : t().publish;
}

// The switch flips at once and settles on the server's answer. Every card and the lightbox
// holding the photograph follow, so a card drawn meanwhile never acts on an old copy.
async function togglePublished(item) {
  if (publishing.has(item.id)) return;
  publishing.add(item.id);
  const show = (hidden) => {
    const copies = [...el.digest.querySelectorAll(".photo")].map((figure) => photoItems.get(figure));
    for (const copy of [item, lightbox?.item, ...copies]) {
      if (copy?.id === item.id) copy.hidden = hidden;
    }
    for (const node of document.querySelectorAll(".publish-button")) {
      if (node.dataset.item === item.id) paintPublished(node, item);
    }
  };
  const hidden = !item.hidden;
  show(hidden);
  try {
    const response = await fetch(`/api/admin/items/${encodeURIComponent(item.id)}`, {
      method: "PATCH",
      credentials: "same-origin",
      headers: { Accept: "application/json", "Content-Type": "application/json" },
      body: JSON.stringify({ hidden }),
      signal: AbortSignal.timeout(FETCH_TIMEOUT_MS),
    });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    show(Boolean((await response.json()).hidden));
  } catch {
    // A refused change did not happen. A lost answer may hide one that did; the feed's new
    // revision brings it with the next refresh.
    show(!hidden);
  } finally {
    publishing.delete(item.id);
  }
}

function imageNewsCard(item) {
  const article = card(item);
  article.classList.add("image-news-card");
  const image = item.image?.url;
  if (!image) return article;
  const link = document.createElement("a");
  link.className = "image-news-media";
  link.href = item.url;
  link.target = "_blank";
  link.rel = "noopener noreferrer";
  const element = document.createElement("img");
  element.src = image;
  element.alt = pick(item.image, "caption") || pick(item, "title");
  element.loading = "lazy";
  element.fetchPriority = "low";
  element.decoding = "async";
  element.referrerPolicy = "no-referrer";
  element.addEventListener("error", () => link.remove(), { once: true });
  link.append(element);
  article.prepend(link);
  // The headline follows the photograph; a caption that says more than the headline closes
  // the card with its credit.
  const caption = pick(item.image, "caption");
  if (caption && caption !== pick(item, "title")) {
    const credit = item.image.credit ? ` · ${item.image.credit}` : "";
    article.append(span(`${caption}${credit}`, "image-news-caption"));
  }
  return article;
}

function totalItems(digest) {
  // 收藏 counts what it shows.
  return (digest?.topics || []).reduce((sum, group) => sum + (group.total ?? group.items.length), 0);
}

function emptyState(groups, day) {
  const box = document.createElement("div");
  box.className = "empty muted";
  if (state.topic === SAVED_ID) {
    box.append(!viewerRole() ? t().savedSignedOut : state.q ? t().savedNone : t().savedEmpty);
    if (!viewerRole()) {
      box.append(document.createElement("br"), Object.assign(document.createElement("a"), {
        className: "button button-secondary button-small", href: "/me/", textContent: t().signIn,
      }));
    }
    return box;
  }
  box.append(state.personal ? t().personalEmpty : t().empty);
  // A logged-in catalogue always contains public topics, so checking
  // `state.topics.length` here would hide the management link even when the
  // account has no personal topic (or the selected day is empty).
  if (state.personal) {
    box.append(document.createElement("br"));
    const manage = document.createElement("a");
    manage.className = "button button-secondary button-small";
    manage.href = "/me/";
    manage.textContent = t().manageTopics;
    box.append(manage);
  }
  const latest = groups.map((group) => group.latest_day).filter(Boolean).sort().pop();
  if (latest && latest !== day) {
    box.append(document.createElement("br"));
    box.append(button(`${t().latest} · ${latest}`, () => navigate({ day: "" }), "button button-secondary button-small"));
  }
  return box;
}

function disclosure(className, label) {
  const details = document.createElement("details");
  details.className = className;
  const summary = document.createElement("summary");
  summary.textContent = label;
  details.append(summary);
  return details;
}

function skillTrends({ recent, previous, skills }) {
  const text = t();
  const box = disclosure("skill-trends", text.skills);
  box.firstChild.append(span(`${text.recentWeek} · ${text.sample(recent)}`, "muted"));
  const table = document.createElement("table");
  table.setAttribute("aria-label", text.skills);
  const head = table.createTHead().insertRow();
  const columns = [text.skill, text.recentWeek];
  if (previous) columns.push(text.priorWeek);
  for (const column of columns) {
    const th = document.createElement("th");
    th.textContent = column;
    head.append(th);
  }
  const body = table.createTBody();
  for (const skill of skills) {
    const row = body.insertRow();
    row.insertCell().textContent = skill.name;
    row.insertCell().textContent = skill.recent;
    if (previous) row.insertCell().textContent = skill.previous;
  }
  const prior = previous ? `${text.priorWeek} · ${text.sample(previous)}${state.lang === "en" ? ". " : "。"}` : "";
  box.append(table, span(prior + text.sampleNote, "muted"));
  return box;
}

function jobDetails(article, job, title, summary) {
  const task = document.createElement("p");
  task.textContent = job.task;
  const requirements = document.createElement("dl");
  for (const key of ["required", "preferred"]) {
    if (!job[key]) continue;
    const term = document.createElement("dt");
    term.textContent = t()[key];
    const value = document.createElement("dd");
    value.textContent = job[key];
    requirements.append(term, value);
  }
  const full = disclosure("job-summary", t().fullSummary);
  if (title !== job.role) full.append(span(title, "item-source"));
  full.append(summary);
  article.classList.add("job-item");
  article.append(task, requirements, full);
}

function card(item, reading = false) {
  const article = document.createElement("article");
  article.className = "item";

  const meta = document.createElement("div");
  meta.className = "item-meta";
  // Publication dates are often only known to the day and arrive as midnight UTC;
  // the collection time is the reliable freshness signal shown in the feed.
  const job = item.job?.[state.lang];
  meta.append(span(item.source || hostOf(item.url), "item-source"));
  if (job?.location) meta.append(span(job.location, "job-location"));
  else meta.append(span("·", "item-dot"));
  meta.append(span(relativeTime(item.first_seen_at), "item-time"));
  // Only industry-level events (5): a 4 went to two items in five, too many to stand out.
  if (item.importance === 5) meta.append(span(t().top, "badge badge-top"));
  if (Date.parse(item.first_seen_at) > state.lastVisit) meta.append(span(t().fresh, "badge badge-new"));
  meta.append(PublicPage.bookmark(item.id));

  const title = document.createElement("h3");
  title.className = "item-title";
  const link = document.createElement("a");
  // A read, or a kept story that is a page of ours, opens here; news opens where it was published.
  const path = reading ? `/reads/${item.id}` : item.path;
  link.href = path ? `${path}${state.lang === "en" ? "?lang=en" : ""}` : item.url;
  if (!path) {
    link.target = "_blank";
    link.rel = "noopener noreferrer";
  }
  link.textContent = job?.role || pick(item, "title");
  title.append(link);

  const summary = document.createElement("p");
  summary.className = "item-summary";
  summary.textContent = pick(item, "summary");

  article.append(meta, title);
  if (job) {
    jobDetails(article, job, pick(item, "title"), summary);
    return article;
  }
  article.append(summary);
  const tags = state.lang === "en" && item.tags_en?.length ? item.tags_en : item.tags || [];
  if (tags.length) {
    const list = document.createElement("div");
    list.className = "item-tags";
    list.append(...tags.map((tag) => span(tag, "tag")));
    article.append(list);
  }
  return article;
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const name = (topic) => (state.lang === "en" && topic.name_en) || topic.name;
const pick = (item, field) => (state.lang === "en" && item[`${field}_en`]) || item[field];
const sourceLink = PublicPage.link;
const formatterCache = new Map();

function formatter(kind, locale, options) {
  const key = `${kind}:${locale}:${JSON.stringify(options)}`;
  let value = formatterCache.get(key);
  if (!value) {
    value = kind === "relative"
      ? new Intl.RelativeTimeFormat(locale, options)
      : new Intl.DateTimeFormat(locale, options);
    formatterCache.set(key, value);
  }
  return value;
}

function button(label, onClick, className) {
  const node = document.createElement("button");
  node.type = "button";
  node.className = className;
  node.textContent = label;
  node.addEventListener("click", onClick);
  return node;
}

function span(text, className) {
  const node = document.createElement("span");
  node.className = className;
  node.textContent = text;
  return node;
}

function hostOf(url) {
  try {
    return new URL(url).hostname.replace(/^www\./u, "");
  } catch {
    return "";
  }
}

function todayIn(timeZone) {
  return formatter("date", "en-CA", { timeZone, year: "numeric", month: "2-digit", day: "2-digit" }).format(new Date());
}

function formatDay(day, timeZone) {
  const [year, month, date] = day.split("-").map(Number);
  const label = formatter("date", t().locale, {
    year: year === new Date().getFullYear() ? undefined : "numeric",
    month: "long",
    day: "numeric",
    weekday: "long",
  }).format(new Date(year, month - 1, date));
  return day === todayIn(timeZone) ? `${t().today} · ${label}` : label;
}

function relativeTime(iso) {
  const timestamp = Date.parse(iso);
  if (!Number.isFinite(timestamp)) return "";
  const minutes = Math.round((timestamp - Date.now()) / 60000);
  const format = formatter("relative", t().locale, { numeric: "auto" });
  if (Math.abs(minutes) < 60) return format.format(minutes, "minute");
  if (Math.abs(minutes) < 60 * 24) return format.format(Math.round(minutes / 60), "hour");
  if (Math.abs(minutes) < 60 * 24 * 7) return format.format(Math.round(minutes / 1440), "day");
  return formatter("date", t().locale, { month: "short", day: "numeric" }).format(new Date(iso));
}
