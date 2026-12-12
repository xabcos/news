const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { test } = require("node:test");
const { setImmediate: settle } = require("node:timers/promises");
const { runInNewContext } = require("node:vm");

const script = readFileSync(require.resolve("../pages/app.js"), "utf8");
const digest = { day: "2026-09-02", topics: [] };
const archive = { days: [{ day: digest.day }, { day: "2026-09-01" }] };

// Control the order of the network replies, including one that finishes after navigation.
function page(role = "") {
  const requests = [];
  const loader = {
    replaceChildren() { this.retry = null; },
    append(message, space, retry) { this.retry = retry; },
  };
  const document = {
    cookie: role,
    querySelector: (name) => name === "#loadMore" ? loader : { querySelector() {}, append() {} },
    addEventListener() {},
    documentElement: { scrollHeight: 2000 },
  };
  const app = runInNewContext(`${script}
    loadWorth = clearDigest = renderTabs = renderDayBlock = () => {};
    setStatus = (text) => { if (text) throw new Error(text); };
    button = (_, click) => click;
    render = () => { drawn.push(state.timeline[0].day); updateHistoryLoader(); };
    fetchJson = request;
    ({ state, load, loadOlder, pagePath, drawn })
  `, {
    document, AbortController, URLSearchParams, IntersectionObserver: class {},
    location: { search: "", pathname: "/" }, history: { replaceState() {} },
    window: { innerHeight: 500, scrollY: 0, setTimeout() {} }, drawn: [],
    PublicPage: {
      role: () => document.cookie,
      readPath: (path) => document.cookie === "admin" ? "/api/admin/preview" + path : path,
    },
    request: (path, { signal }) => new Promise((resolve, reject) => {
      requests.push({ path, signal, resolve, reject });
    }),
  });
  return { ...app, requests, loader };
}

test("news renders before the archive, and retry only fetches the archive", async () => {
  const { load, state, requests, drawn, loader } = page();
  const ready = load();
  assert.deepEqual(requests.map((r) => r.path), ["/digest?limit=6", "/days?limit=366"]);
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
  assert.equal(requests[2].path, "/digest?limit=6");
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
  assert.equal(pagePath(digest.day), "/api/me/feed?day=2026-09-02&limit=6&compact=true");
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
      : "/api/me/feed?day=2026-09-01&limit=6&compact=true");
    requests[1].resolve(topic ? previous : { digest: previous });
    await older;
    assert.equal(state.timeline[1], previous);
    assert.equal(state.historyDone, true);
    assert.equal(state.historyError, false);
  }
});
