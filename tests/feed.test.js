const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { test } = require("node:test");
const { setImmediate: settle } = require("node:timers/promises");
const { runInNewContext } = require("node:vm");

const script = readFileSync(require.resolve("../pages/app.js"), "utf8");
const publicScript = readFileSync(require.resolve("../pages/public.js"), "utf8");
const digest = { day: "2026-09-02", topics: [] };
const archive = { days: [{ day: digest.day }, { day: "2026-09-01" }] };

function element() {
  return {
    children: [],
    classList: { add() {}, toggle() {} },
    get childElementCount() { return this.children.length; },
    get lastElementChild() { return { remove: () => this.children.pop() }; },
    append(...nodes) { this.children.push(...nodes); },
    replaceChildren(...nodes) { this.children = nodes; },
    setAttribute(name, value) { this[name] = value; },
    addEventListener(name, listener) { this[name] = listener; },
    querySelector() {},
    scrollIntoView() {},
  };
}

// Control the order of the network replies, including one that finishes after navigation.
function page(role = "", fetch) {
  const requests = [];
  const loader = {
    replaceChildren() { this.retry = null; },
    append(message, space, retry) { this.retry = retry.click; },
  };
  const document = {
    cookie: role,
    querySelector: (name) => name === "#loadMore" ? loader : element(),
    createElement: element,
    addEventListener() {},
    documentElement: { scrollHeight: 2000 },
  };
  const helpers = {};
  runInNewContext(publicScript, { window: helpers, document, URL });
  const app = runInNewContext(`${script}
    const featured = loadWorth;
    loadWorth = clearDigest = renderTabs = renderDayBlock = () => {};
    setStatus = (text) => { if (text) throw new Error(text); };
    render = () => { drawn.push(state.timeline[0].day); updateHistoryLoader(); };
    const get = fetchJson;
    fetchJson = request;
    ({ state, load, loadOlder, pagePath, drawn, featured, worth: el.worth, worthWide, card,
       insertBefore, document, window, get, appendSources, topicPage })
  `, {
    document, fetch, AbortController, URL, URLSearchParams, IntersectionObserver: class {},
    location: { search: "", pathname: "/" }, history: { replaceState() {} },
    window: { innerHeight: 500, scrollY: 0, setTimeout() {}, clearTimeout() {}, matchMedia: () => ({ matches: false }) }, drawn: [],
    PublicPage: {
      link: helpers.PublicPage.link,
      role: () => document.cookie,
      bookmark: element,
      readPath: (path) => document.cookie === "admin" ? "/api/admin/preview" + path : path,
    },
    request: (path, { signal }) => new Promise((resolve, reject) => {
      requests.push({ path, signal, resolve, reject });
    }),
  });
  return { ...app, requests, loader };
}

test("daily sources skip missing and unsafe links, preserving order and outlet numbering", () => {
  const { appendSources } = page();
  const parent = element();
  const sources = new Map([
    [1, { url: "https://example.org/a", source: "Daily" }],
    [2, { url: "https://example.org/b", source: "Daily" }],
    [3, { url: "file:///ignored" }],
    [4, { url: "https://www.example.com/story" }],
  ]);
  appendSources(parent, sources, [0, 3]);
  assert.equal(parent.children.length, 0);
  appendSources(parent, sources, [2, 0, 3, 2, 1, 4]);
  const [, ...links] = parent.children[0].children;
  assert.deepEqual(links.map((link) => [link.href, link.textContent]), [
    ["https://example.org/b", "Daily ↗"],
    ["https://example.org/a", "Daily 2 ↗"],
    ["https://www.example.com/story", "example.com ↗"],
  ]);
});

test("topic links preserve their catalogue section and page language", () => {
  const { topicPage, state } = page();
  assert.equal(topicPage("movie"), "/culture/movie");
  assert.equal(topicPage("reads"), "/reads");
  state.lang = "en";
  assert.equal(topicPage("eink"), "/gadgets/eink?lang=en");
  assert.equal(topicPage("gadgets"), "/gadgets?lang=en");
});

test("only public GETs use the request mode of a plain fetch preload", async () => {
  const { get } = page("", async (_, options) => ({ ok: true, json: () => options }));
  const feed = await get("/digest?limit=4");
  assert.equal(feed.mode, "no-cors");
  assert.equal(feed.credentials, "include");
  for (const path of ["/api/me/feed", "/api/admin/preview/digest"]) {
    const options = await get(path);
    assert.equal(options.cache, "no-store");
    assert.equal(options.mode, undefined);
    assert.equal(options.credentials, undefined);
  }
});

test("a late page above the selected section keeps its heading still", () => {
  const { insertBefore, document, window } = page();
  let top = 64;
  const jumps = [];
  document.activeElement = { matches: () => true, getBoundingClientRect: () => ({ top }) };
  window.scrollBy = ({ top, behavior }) => jumps.push([top, behavior]);
  const loader = {
    getBoundingClientRect: () => ({ top: 32 }),
    before() { top += 900; },
  };
  insertBefore(loader, [element()]);
  assert.deepEqual(jumps, [[900, "instant"]]);
  // Once the reader has scrolled away, the visible loader can expand normally.
  top = -100;
  insertBefore(loader, [element()]);
  assert.equal(jumps.length, 1);
});

test("image requests start with their loading and referrer policies already set", () => {
  const window = {};
  class Image {
    set src(url) {
      this.request = [url, this.loading, this.fetchPriority, this.referrerPolicy];
    }
  }
  runInNewContext(publicScript, { window, Image, document: { createElement: element, documentElement: {} } });
  assert.deepEqual(window.PublicPage.image("first", "", { lead: true }).request,
    ["first", "eager", "high", "no-referrer"]);
  assert.deepEqual(window.PublicPage.image("next", "").request,
    ["next", "lazy", undefined, "no-referrer"]);
});

function navigation(mobile = false) {
  const paths = ["/", ...Array.from({ length: 12 }, (_, n) => "/?topic=t" + n),
    "/research?lang=en", "/articles?lang=en", "/people?lang=en", "/tracker?lang=en", "/?topic=travel&lang=en", "/reads"];
  const links = paths.map((path, index) => ({
    href: "https://example.org" + path, textContent: path,
    getBoundingClientRect() {
      const left = 46 + index * 50 - tabs.scrollLeft;
      return { left, right: left + 48, width: this.hidden ? 0 : 48 };
    },
  }));
  let current = links.at(-1), sync, resize, trigger, hidden = false, offset = 0;
  const tabs = {
    ...element(), children: links, firstElementChild: links[0], clientWidth: 248, querySelector: () => current,
    get scrollLeft() { return offset; },
    set scrollLeft(x) { offset = Math.max(0, Math.min(x, links.length * 50 - 2 - this.clientWidth)); },
    getBoundingClientRect() { return { left: 46, right: 46 + this.clientWidth }; },
  };
  const tools = { ...element(), replaceWith(button) { trigger = button; } };
  const bar = element();
  bar.querySelector = name => ({ ".tabs": tabs, ".tools": tools })[name];
  bar.classList.toggle = (name, on) => { if (name === "is-hidden") hidden = on; };
  const window = { ...element(), matchMedia: () => ({ matches: mobile }), scrollY: 0 };
  const document = {
    body: element(), documentElement: {}, cookie: "", createElement: element,
    querySelectorAll: () => [], addEventListener() {},
    querySelector: name => name === ".topbar" ? bar : element(),
  };
  class Observer {
    constructor(callback) { this.callback = callback; }
    observe(target) {
      if (target === tabs) resize = this.callback;
      else sync = this.callback;
    }
  }
  const sessionStorage = { getItem: () => null, setItem(key, value) { this[key] = value; } };
  runInNewContext(publicScript, {
    window, document, URL, sessionStorage, ResizeObserver: Observer, MutationObserver: Observer,
    WheelEvent: { DOM_DELTA_LINE: 1, DOM_DELTA_PAGE: 2 },
  });
  window.PublicPage.init();
  return {
    tabs, links, paths, trigger, tools, dialog: bar.children[0], resize, window, sessionStorage,
    hidden: () => hidden,
    select(tab) { current = tab; sync(); },
  };
}

test("desktop and mobile keep every section in order and reveal only an out-of-view selection", () => {
  for (const mobile of [false, true]) {
    const nav = navigation(mobile);
    const { tabs, links, paths, trigger, select, window } = nav;
    const visible = () => tabs.children.filter(tab => !tab.hidden).map(tab => tab.textContent);
    assert.deepEqual(visible(), paths);
    assert.ok(nav.dialog.children[0].children.includes(nav.tools));
    assert.equal(trigger.textContent, "");
    assert.equal(trigger["aria-label"], "/reads · 全部栏目");
    window.scrollY = 240;
    window.scroll();
    assert.equal(nav.hidden(), false);

    const end = (links.length - 5) * 50;
    assert.equal(tabs.scrollLeft, end);
    select(links.at(-2));
    assert.equal(tabs.scrollLeft, end, "the new tab was already visible");
    tabs.scrollLeft = 0;
    select(links.at(-2));
    assert.equal(tabs.scrollLeft, 0, "a feed refresh leaves manual scrolling alone");
    select(links[5]);
    assert.equal(tabs.scrollLeft, 50);
    tabs.clientWidth = 198;
    nav.resize();
    assert.equal(tabs.scrollLeft, 100);
    window.pagehide();
    assert.equal(nav.sessionStorage["news.tabs.scrollLeft"], 100);
    select(links[0]);
    assert.equal(tabs.scrollLeft, 0);
    assert.deepEqual(visible(), paths);
  }
});

test("the wheel moves overflowing tabs without taking over native gestures or scrolling at the ends", () => {
  const { tabs } = navigation();
  function wheel(deltaY, options = {}) {
    let prevented = false;
    tabs.wheel({ currentTarget: tabs, cancelable: true, deltaY, ...options, preventDefault() { prevented = true; } });
    return prevented;
  }
  assert.equal(wheel(25), false, "already at the right end");
  assert.equal(wheel(-1, { deltaMode: 2 }), true);
  const left = tabs.scrollLeft;
  for (const native of [{ deltaX: 4 }, { ctrlKey: true }, { metaKey: true }, { shiftKey: true }, { cancelable: false }]) {
    assert.equal(wheel(10, native), false);
    assert.equal(tabs.scrollLeft, left);
  }
  assert.equal(wheel(12), true);
  assert.equal(tabs.scrollLeft, left + 12);
  assert.equal(wheel(-2, { deltaMode: 1 }), true);
  assert.equal(tabs.scrollLeft, left + 12 - 32);
  tabs.scrollLeft = 0;
  assert.equal(wheel(-10), false);
  tabs.clientWidth = 1200;
  assert.equal(wheel(10), false, "all tabs fit");
});

test("job cards keep the source and full summary and omit unspecified requirements", () => {
  const { card, state } = page();
  const item = { source: "Lab", title: "A hiring announcement", url: "https://example.org/jobs/1",
    summary: "Original summary", summary_en: "English summary" };
  assert.equal(card(item).children.at(-1).textContent, item.summary);
  state.lang = "en";
  item.job = { en: { role: "Engineer", task: "Build tools", required: "Rust" } };
  const [meta, title, task, requirements, full] = card(item).children;
  assert.equal(meta.children[0].textContent, "Lab");
  assert.equal(title.children[0].href, item.url);
  assert.equal(title.children[0].textContent, "Engineer");
  assert.equal(task.textContent, "Build tools");
  assert.deepEqual(requirements.children.map(node => node.textContent), ["Required", "Rust"]);
  assert.deepEqual(full.children.map(node => node.textContent), ["Full summary", item.title, item.summary_en]);
});

test("featured articles expand locally, keep their DOM on refresh and adapt to the viewport", async () => {
  const { requests, featured, worth, worthWide } = page();
  const articles = Array.from({ length: 12 }, (_, id) => ({ id, title: String(id), kind: "share" }));
  const refresh = async () => {
    const ready = featured(new AbortController().signal);
    requests.at(-1).resolve({ data: { articles }, etag: "same" });
    await ready;
  };
  await refresh();
  const [, cards, more] = worth.children;
  assert.equal(cards.childElementCount, 4);
  assert.equal(more.textContent, "展开其余 8 篇");
  more.click({ detail: 1 });
  assert.equal(cards.childElementCount, 12);
  assert.equal(more["aria-expanded"], "true");
  assert.equal(requests.length, 1);
  await refresh();
  assert.equal(worth.children[1], cards);
  worthWide.matches = true;
  worthWide.onchange();
  assert.equal(cards.childElementCount, 12);
  more.click({ detail: 1 });
  assert.equal(cards.childElementCount, 6);
  assert.equal(more.textContent, "展开其余 6 篇");
  assert.equal(more["aria-expanded"], "false");
  worthWide.matches = false;
  worthWide.onchange();
  assert.equal(cards.childElementCount, 4);
});

test("late featured replies stay hidden after navigation and short lists need no toggle", async () => {
  const { state, requests, featured, worth } = page();
  const previous = new AbortController();
  const ready = featured(previous.signal);
  previous.abort();
  state.topic = "x";
  await featured(new AbortController().signal);
  const reply = { data: { articles: [{ id: "one", kind: "share" }] }, etag: "v1" };
  requests[0].resolve(reply);
  await ready;
  assert.equal(worth.hidden, true);
  state.topic = "";
  const back = featured(new AbortController().signal);
  requests[1].resolve(reply);
  await back;
  assert.equal(worth.hidden, false);
  assert.equal(worth.children[2].hidden, true);
});

test("news renders before the archive, and retry only fetches the archive", async () => {
  const { load, state, requests, drawn, loader } = page();
  const ready = load();
  assert.deepEqual(requests.map((r) => r.path), ["/digest?limit=4", "/days?limit=366"]);
  requests[0].resolve(digest);
  await settle();
  assert.deepEqual(drawn, [digest.day]);
  requests[1].reject(new Error("archive unavailable"));
  await ready;
  await settle();
  const retry = loader.retry();
  assert.equal(requests[2].path, "/days?limit=366");
  requests[2].resolve(archive);
  await retry;
  assert.equal(loader.retry, null);
  assert.equal(state.historyDone, false);
  assert.deepEqual(drawn, [digest.day]);
});

test("navigation ignores late replies and accepts the new archive arriving first", async () => {
  const { load, state, requests, drawn } = page();
  const previous = load();
  state.topic = "x";
  const current = load();
  assert.ok(requests[1].signal.aborted);
  requests[3].resolve(archive);
  requests[2].resolve(digest);
  await current;
  requests[1].resolve({ days: [] });
  requests[0].resolve({ ...digest, day: "2026-08-31" });
  await previous;
  assert.equal(state.historyDone, false);
  assert.equal(state.days.length, 2);
  assert.deepEqual(drawn, [digest.day]);
});

test("an expired administrator preview falls back to public news", async () => {
  const { load, requests, drawn, pagePath } = page("admin");
  assert.match(pagePath(digest.day, "w", "cursor"), /^\/api\/admin\/preview\/digest\?/);
  const previous = load();
  requests[1].reject({ status: 401 });
  await settle();
  assert.ok(requests[0].signal.aborted);
  assert.equal(requests[2].path, "/digest?limit=4");
  requests[2].resolve(digest);
  requests[3].resolve(archive);
  requests[0].resolve(digest);
  await previous;
  assert.deepEqual(drawn, [digest.day]);
});

test("only confirmed public topics use the shared digest for a signed-in reader", () => {
  const { state, pagePath } = page("user");
  state.personal = true;
  state.topics = [{ id: "x", own: false }, { id: "mine", own: true }];
  assert.equal(pagePath(digest.day, "x", "cursor"), "/digest?topic=x&day=2026-09-02&limit=12&after=cursor");
  assert.equal(pagePath(digest.day), "/api/me/feed?day=2026-09-02&limit=4&compact=true");
  for (const topic of ["mine", "unknown"]) {
    assert.match(pagePath(digest.day, topic, "cursor"), /^\/api\/me\/feed\?.*&compact=true$/);
  }
  assert.equal(pagePath(digest.day, "saved", "cursor"), "/api/me/bookmarks?after=cursor&q=");
});

test("history accepts both a public digest and a compact personal reply", async () => {
  for (const topic of ["x", ""]) {
    const { state, requests, load, loadOlder } = page("user");
    state.personal = true;
    state.topic = topic;
    const ready = load();
    requests[0].resolve({ digest, ...archive, topics: [{ id: "x", own: false }] });
    await ready;
    const older = loadOlder();
    const previous = { ...digest, day: archive.days[1].day };
    assert.equal(requests[1].path, topic
      ? "/digest?topic=x&day=2026-09-01&limit=12"
      : "/api/me/feed?day=2026-09-01&limit=4&compact=true");
    requests[1].resolve(topic ? previous : { digest: previous });
    await older;
    assert.equal(state.timeline[1], previous);
    assert.equal(state.historyDone, true);
    assert.equal(state.historyError, false);
  }
});

test("run costs count only new items and include paid runs that found none", async () => {
  const { costPerItem } = await import("../pages/me/workspace.js");
  const run = (cost_ticks, new_count, status = "ok") => ({ cost_ticks, new_count, status });
  assert.equal(costPerItem([run(1e9, 0)]), "—");
  assert.equal(costPerItem([run(0, 3), run(undefined, 2)]), "—");
  assert.equal(costPerItem([run(1, 2)]), "<$0.0001");
  assert.equal(costPerItem([run(1e9, 2), run(2e9, 1), run(3e9, 0), run(0, 10), run(1e9, 0, "failed")]), "$0.2000");
});
