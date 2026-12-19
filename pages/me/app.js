import { $, api, node, button, withBusy, toast, reportError, openDialog, closeDialog, bindDialogs, backToTop, confirmDelete, safeUrl, formatTime, cost } from "./ui.js";
import { createAccount } from "./account.js";
import { createArticles } from "./articles.js?v=2";
import { createResearch } from "./research.js?v=2";
import { setupWorkspace, showSection, showTab, renderSidebar, renderHeader, revealTopic, picker, expandBrief, costPerItem } from "./workspace.js?v=2";

let session = null;
let authController;
const form = $("#topicForm");
const numericFields = ["window_end", "max_items", "lookback_hours", "daily_run_cap", "sort_weight"];
const publicFields = ["name_en", "description", "model", "reasoning_effort"];
const statusText = { ok: "完成", failed: "失败", running: "运行中", interrupted: "已中断" };
// 𝑳𝑳𝑴 keeps a model catalogue instead of news items; its panel shows providers and changes.
const CATALOG_ID = "llm";
const DAILY_INTERVAL = 1440;
const pad = (value) => String(value ?? 0).padStart(2, "0");
const startTime = (topic) => `${pad(topic.window_start)}:${pad(topic.window_start_minute)}`;
const sourceKinds = { pricing: "定价页", models: "模型页", changelog: "更新日志" };
const changeKinds = { added: "新增", price: "调价", spec: "规格", status: "状态", removed: "下线", vendor_added: "服务商上线", vendor_removed: "服务商下线" };
const vendorStates = { active: "在线", candidate: "候选", offline: "已下线" };

bindDialogs();
backToTop();
bindEvents();
buildScheduleInputs();
void authenticate(takeLoginToken());

function beginAuthRequest() {
  authController?.abort();
  authController = new AbortController();
  return authController.signal;
}

async function authenticate(token) {
  const signal = beginAuthRequest();
  endSession();
  $("#authView").classList.add("hidden");
  $("#appView").classList.add("hidden");
  try {
    if (token) await api("/api/auth/email/consume", { method: "POST", body: { token }, signal });
    await enterApp(await api("/api/me", { signal }));
  } catch (error) {
    if (!signal.aborted) {
      showAuth();
      if (token || error.status !== 401) reportError(error);
    }
  }
}

function bindEvents() {
  $("#loginForm").addEventListener("submit", (event) => {
    event.preventDefault();
    void withBusy($("#loginForm button"), "正在发送…", async () => {
      const data = await api("/api/auth/email/start", { method: "POST", body: { email: $("#email").value.trim() }, signal: beginAuthRequest() });
      $("#sentEmail").textContent = data.email;
      $("#loginForm").classList.add("hidden");
      $("#mailSent").classList.remove("hidden");
      const url = safeUrl(data.login_url, true);
      const link = $("#devLoginLink");
      link.classList.toggle("hidden", !url);
      if (url) link.href = url;
      else link.removeAttribute("href");
      (url ? link : $("#sendAgain")).focus();
    });
  });
  $("#sendAgain").addEventListener("click", resetLoginForm);
  window.addEventListener("hashchange", () => {
    const token = takeLoginToken();
    if (token) void authenticate(token);
  });
  $("#logoutButton").addEventListener("click", () => leaveEditor(() => withBusy($("#logoutButton"), "退出中…", async () => {
    await session.request("/api/auth/logout", { method: "POST" });
    showAuth();
  })));
  $("#newTopicButton").addEventListener("click", () => openEditor());
  bindWorkspace();
  $("#refreshButton").addEventListener("click", () => withBusy($("#refreshButton"), null, () => refresh(session)));
  $("#refreshItemsButton").addEventListener("click", () => withBusy($("#refreshItemsButton"), null, () => loadItems(session)));
  $("#itemsDay").addEventListener("change", () => void loadItems(session));
  $("#latestButton").addEventListener("click", () => { $("#itemsDay").value = ""; void loadItems(session); });
  $("#refreshRuns").addEventListener("click", () => withBusy($("#refreshRuns"), null, () => loadRuns(session)));
  form.noValidate = true;
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    saveTopic(session);
  });
  $("#deleteTopicButton").addEventListener("click", deleteTopic);
  $("#copyUrlButton").addEventListener("click", () => withBusy($("#copyUrlButton"), "复制中…", async () => {
    await navigator.clipboard.writeText(`${location.origin}/digest?topic=${encodeURIComponent(session.editing.id)}`);
    toast("公共地址已复制");
  }));
  document.addEventListener("visibilitychange", () => {
    const s = session;
    if (!s) return;
    clearTimeout(s.timer);
    if (document.visibilityState === "visible") void refresh(s).catch(reportError);
  });
}

function bindWorkspace() {
  $("#workspaceNav").addEventListener("click", (event) => {
    const section = event.target.closest("button")?.dataset.section;
    const s = session;
    if (!section || section === s.section) return;
    showSection(s, section);
    if (section === "research") void s.research.load().catch(reportError);
    if (section === "topics") {
      revealTopic();
      loadTab(s);
    }
  });
  $("#topicTabs").addEventListener("click", (event) => {
    const tab = event.target.dataset.tab;
    if (!tab || tab === session.tab) return;
    showTab(session, tab);
    loadTab(session);
  });
  $("#topicSearch").addEventListener("input", () => renderSidebar(session));
  $("#topicSearch").addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.isComposing) $("#topicList button")?.click();
  });
  $("#topicFilter").addEventListener("change", () => renderSidebar(session));
  $("#openPicker").addEventListener("click", () => picker(true));
  $("#closePicker").addEventListener("click", () => picker(false));
  $("#topicList").addEventListener("click", (event) => {
    const id = event.target.closest("button[data-id]")?.dataset.id;
    if (!id) return;
    if (session.admin && id === session.selected) return picker(false);
    leaveEditor(() => selectTopic(session, id));
  });
  $("#addTopic").addEventListener("click", () => leaveEditor(() => {
    session.previous = session.selected;
    selectTopic(session, null);
    $("#topicName").focus();
  }));
  $("#resetTopic").addEventListener("click", () => {
    if (form.inert) return;
    const s = session;
    selectTopic(s, s.selected || s.previous || s.topics[0]?.id);
  });
  $("#runTopic").addEventListener("click", () => runTopic(session, session.editing).catch(reportError));
  $("#expandBrief").addEventListener("click", expandBrief);
  $("#briefDialog").addEventListener("close", restoreBrief);
  document.addEventListener("input", (event) => {
    const s = session;
    if (!s?.admin || event.target.form !== form) return;
    message("topicFormMessage", "");
    const dirty = snapshot() !== s.baseline;
    if (dirty !== s.dirty) {
      s.dirty = dirty;
      renderHeader(s);
    }
  });
  window.addEventListener("beforeunload", (event) => {
    if (!session?.dirty) return;
    event.preventDefault();
    event.returnValue = true;
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && $("#topicArea").classList.contains("choosing") && !$("dialog[open]")) picker(false);
    if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== "s" || event.isComposing) return;
    if (!session?.admin || session.section !== "topics" || session.tab !== "settings" || !session.initialized) return;
    event.preventDefault();
    if (!$("dialog[open]") || $("#briefDialog").open) form.requestSubmit();
  });
}

function restoreBrief() {
  if (!$("#briefDialog").open && $("#briefDialog textarea")) $("#briefField").append($("#topicBrief"));
}

function buildScheduleInputs() {
  $("#windowEnd").replaceChildren(...Array.from({ length: 24 }, (_, i) => {
    const option = node("option", "", `${i + 1}:00`);
    option.value = String(i + 1);
    return option;
  }));
  $("#weekdays").replaceChildren(...["一", "二", "三", "四", "五", "六", "日"].map((day, i) => {
    const label = node("label");
    const input = node("input");
    input.type = "checkbox";
    input.name = "weekdays";
    input.value = String(i + 1);
    label.append(input, `周${day}`);
    return label;
  }));
}

function takeLoginToken() {
  const fragment = new URLSearchParams(location.hash.slice(1));
  const token = fragment.get("login_token");
  if (token) {
    fragment.delete("login_token");
    history.replaceState(null, "", `${location.pathname}${location.search}${fragment.size ? `#${fragment}` : ""}`);
  }
  return token;
}

function resetLoginForm() {
  $("#loginForm").classList.remove("hidden");
  $("#mailSent").classList.add("hidden");
  $("#sentEmail").textContent = "";
  $("#devLoginLink").removeAttribute("href");
  $("#email").focus();
}

function endSession() {
  if (session) {
    session.controller.abort();
    clearTimeout(session.timer);
    session.account?.destroy();
    session.articles?.destroy();
    session.research?.destroy();
  }
  session = null;
  document.querySelectorAll("dialog[open]").forEach(closeDialog);
  form.reset();
  for (const id of ["topicList", "itemList", "runsBody", "accountSummary", "planOffer", "ordersList", "paymentContent"]) $(`#${id}`).replaceChildren();
  for (const id of ["contentTitle", "itemsMeta", "runsMessage", "topicFormMessage", "confirmTitle", "confirmMessage"]) $(`#${id}`).textContent = "";
  $("#contentPanel").hidden = true;
  $("#profileEmail").textContent = "";
  $("#userStats").textContent = "";
  $("#itemsDay").value = "";
  $("#accountEmail").textContent = "";
  $("#statusLine").textContent = "";
  $("#confirmActionButton").onclick = null;
}

function showAuth() {
  endSession();
  $("#appView").classList.add("hidden");
  $("#authView").classList.remove("hidden");
  resetLoginForm();
}

async function enterApp(data) {
  const s = {
    user: data.user, usage: data.usage, admin: data.user.role === "admin",
    controller: new AbortController(), topics: [], running: new Set(), selected: null,
    itemsVersion: 0, runsVersion: 0, refreshVersion: 0, timer: null,
    timezone: data.usage.timezone, today: { runs: data.usage.runs_today, cost_ticks: 0 },
    users: null,
  };
  session = s;
  s.base = s.admin ? "/api/admin" : "/api/me";
  s.request = async (path, options) => {
    try { return await api(path, { ...options, signal: s.controller.signal }); }
    catch (error) {
      if (error.status === 401 || (error.status === 403 && error.message === "当前账户不可用")) {
        if (session === s) { showAuth(); toast(error.message, "error"); }
        throw new DOMException("Session ended", "AbortError");
      }
      throw error;
    }
  };
  setupWorkspace(s);
  if (!s.admin) s.account = createAccount(s, () => refresh(s));
  s.articles = createArticles(s);
  s.research = createResearch(s);
  void s.articles.load().catch(reportError);
  void s.research.load().catch(reportError);
  $("#authView").classList.add("hidden");
  $("#appView").classList.remove("hidden");
  $("#accountEmail").textContent = s.user.email;
  $("#accountButton").classList.toggle("hidden", s.admin);
  $("#dateTools").classList.toggle("hidden", !s.admin);
  $("#newTopicButton").disabled = true;
  message("topicsMessage", "");
  try { await refresh(s); }
  catch (error) {
    if (session !== s) return;
    if (s.admin) $("#topicArea").classList.add("choosing");
    message("topicsMessage", "主题载入失败，请点击刷新重试。");
    reportError(error);
  }
}

async function refresh(s) {
  if (!s || session !== s) return;
  const version = ++s.refreshVersion;
  clearTimeout(s.timer);
  try {
    const [topics, status, account] = await Promise.all([
      s.request(`${s.base}/topics`), s.request(`${s.base}/status`),
      s.admin ? null : s.request("/api/me"),
    ]);
    if (session !== s || version !== s.refreshVersion) return;
    const selected = topics.find((topic) => topic.id === s.selected);
    const previous = s.topics.find((topic) => topic.id === s.selected);
    const changed = previous?.last_run_at !== selected?.last_run_at || previous?.last_status !== selected?.last_status;
    s.topics = topics;
    s.running = new Set(status.running);
    s.timezone = status.timezone;
    s.today = status.today;
    s.users = status.users || null;
    s.articlesWeight = status.articles_weight;
    if (account) { s.user = account.user; s.usage = account.usage; s.account.update(); }
    // A null selection after loading is the admin's new, possibly blank draft.
    const missing = !selected && (s.selected || !s.admin);
    if (!s.initialized || (missing && !s.dirty)) {
      s.initialized = true;
      selectTopic(s, selected?.id || topics[0]?.id);
      return;
    }
    if (s.admin && selected && !s.dirty && !form.inert && selected.updated_at !== s.editing?.updated_at) {
      openEditor(selected);
    }
    renderTopics(s);
    if (changed || s.tab === "runs") loadTab(s);
  } finally {
    if (session === s && version === s.refreshVersion) scheduleRefresh(s);
  }
}

function scheduleRefresh(s) {
  clearTimeout(s.timer);
  if (document.visibilityState !== "visible") return;
  s.timer = setTimeout(async () => {
    if (session !== s) return;
    if (document.visibilityState !== "visible") return;
    try { await refresh(s); } catch { /* The next scheduled refresh retries. */ }
  }, 3 * 60 * 1000);
}

function message(id, text) {
  const element = $(`#${id}`);
  element.textContent = text;
  element.classList.toggle("hidden", !text);
}

function updateEditorPlanState(s) {
  const topic = s.editing;
  const canCreate = s.user.plan === "pro";
  const minimum = s.admin ? 15 : s.user.limits.min_interval_minutes;
  $("#topicInterval").min = String(minimum);
  $("#intervalHint").textContent = s.admin
    ? "最短 15 分钟 · 1440 表示每天在开始时间运行一次 · 结束时间早于开始时间表示跨午夜"
    : !canCreate && !topic
      ? `可先配置任务，购买 Pro 后创建 · 最短 ${minimum} 分钟`
      : `${s.user.plan === "pro" ? "Pro" : "Free"} 最短 ${minimum} 分钟 · 结束时间早于开始时间表示跨午夜`;
  $("#saveTopicButton").textContent = !topic && !s.admin && !canCreate ? "购买 Pro 后创建" : "保存主题";
  return minimum;
}

function renderTopics(s) {
  if (s.admin) {
    renderSidebar(s);
    renderHeader(s);
    return;
  }
  $("#statusLine").textContent = `今日运行 ${s.today.runs} / ${s.user.limits.daily_run_cap}`;
  const canCreate = s.user.plan === "pro";
  const newTopicButton = $("#newTopicButton");
  newTopicButton.disabled = canCreate && s.topics.length >= s.user.limits.max_topics;
  newTopicButton.textContent = !canCreate ? "＋ 新建主题（Pro）" : "＋ 新建主题";
  newTopicButton.title = !canCreate ? "购买 Pro 后创建抓取任务" : "";
  updateEditorPlanState(s);
  message("topicsMessage", s.topics.length ? "" : "还没有主题，创建一个你关心的方向。");
  const rows = s.topics.map((topic) => {
    const row = node("li", "topic-row");
    const select = node("button", "topic-select");
    select.type = "button";
    if (s.selected === topic.id) select.setAttribute("aria-current", "true");
    const title = node("strong");
    const running = s.running.has(topic.id);
    const status = topic.plan_locked || !topic.enabled ? "" : running ? "running" : topic.last_status || "ok";
    const dot = node("span", `dot ${status}`);
    dot.setAttribute("aria-hidden", "true");
    title.append(dot, topic.name);
    const interval = Math.max(topic.interval_minutes, s.user.limits.min_interval_minutes);
    const cadence = interval >= DAILY_INTERVAL ? `每天 ${startTime(topic)}` : `${interval} 分钟`;
    const detail = topic.plan_locked ? "当前套餐不包含 · 升级 Pro 后恢复" : !topic.enabled ? "已暂停" : running ? "正在抓取…"
      : `${cadence}${topic.next_run_at ? ` · 下次 ${formatTime(topic.next_run_at, s.timezone)}` : " · 等待排程"}${topic.last_status === "failed" ? " · 上次失败" : ""}`;
    select.append(title, node("span", "topic-meta", `${detail}${topic.visible ? "" : " · 前台隐藏"}`));
    select.dataset.id = topic.id;
    const actions = node("div", "topic-actions");
    const run = button(running ? "抓取中" : "抓取", () => runTopic(s, topic), "button-secondary");
    run.disabled = running || !topic.enabled || topic.plan_locked === true;
    if (topic.plan_locked) run.title = "升级 Pro 后恢复";
    else if (!topic.enabled) run.title = "请先启用主题";
    actions.append(run, button("编辑", () => openEditor(topic)));
    row.append(select, actions);
    return row;
  });
  $("#topicList").replaceChildren(...rows);
}

function selectTopic(s, id) {
  if (!s || session !== s) return;
  const topic = id === null ? null : s.topics.find(t => t.id === id) || s.topics[0];
  s.selected = topic?.id ?? null;
  ++s.itemsVersion;
  ++s.runsVersion;
  $("#itemsDay").value = "";
  $("#itemsMeta").textContent = "";
  $("#itemList").replaceChildren();
  $("#runsBody").replaceChildren();
  $("#contentPanel").hidden = !topic;
  if (s.admin) {
    openEditor(topic);
    showTab(s, topic ? s.tab : "settings");
    picker(false);
  }
  renderTopics(s);
  if (s.admin) revealTopic();
  loadTab(s);
}

function loadTab(s) {
  if (s.admin && s.section !== "topics") return;
  if (s.tab === "runs") void loadRuns(s);
  else if (s.tab !== "settings") void loadItems(s);
}

async function loadItems(s) {
  if (!s || session !== s || !s.selected) return;
  const id = s.selected;
  const topic = s.topics.find((topic) => topic.id === id);
  if (!topic) return;
  const version = ++s.itemsVersion;
  const day = s.admin ? $("#itemsDay").value : "";
  $("#contentTitle").textContent = topic.name;
  message("itemsMessage", "");
  const catalog = s.admin && id === CATALOG_ID;
  $("#dateTools").classList.toggle("hidden", !s.admin || catalog);
  if (catalog) return loadCatalog(s, version);
  // Switching topics clears the list first; a reload of the same list replaces it in place.
  try {
    const items = await s.request(`${s.base}/topics/${encodeURIComponent(id)}/items${day ? `?day=${day}` : ""}`);
    if (session !== s || version !== s.itemsVersion) return;
    $("#itemsMeta").textContent = `${day || items[0]?.day || "最近内容"} · ${items.length} 条`;
    message("itemsMessage", items.length ? "" : "暂时没有内容，主题运行后会显示在这里。");
    $("#itemList").replaceChildren(...items.map((item) => renderItem(s, item)));
  } catch (error) {
    if (session === s && version === s.itemsVersion) message("itemsMessage", error.message);
  }
}

function renderItem(s, item) {
  const row = node("li", `item-row${item.pinned ? " is-pinned" : ""}${item.hidden ? " is-hidden" : ""}`);
  const url = item.topic_id === "reads" && !item.hidden ? `/reads/${item.id}` : safeUrl(item.url);
  const link = node(url ? "a" : "strong", "", item.title);
  if (url) { link.href = url; link.target = "_blank"; link.rel = "noopener noreferrer"; }
  const meta = node("div", "item-meta");
  meta.append(node("span", "", item.source), node("span", "", `${formatTime(item.first_seen_at, s.timezone)} 收录`));
  for (const tag of item.tags) meta.append(node("span", "", tag));
  if (s.admin) meta.append(node("span", "", `重要度 ${item.importance} · 出现 ${item.seen_count} 次`));
  row.append(link, node("p", "", item.summary), meta);
  if (s.admin) {
    const actions = node("div", "item-actions");
    const patch = async (body) => {
      await s.request(`${s.base}/items/${item.id}`, { method: "PATCH", body });
      if (s.selected === item.topic_id) await loadItems(s);
    };
    actions.append(button(item.pinned ? "取消置顶" : "置顶", () => patch({ pinned: !item.pinned })),
      button(item.hidden ? "显示" : "隐藏", () => patch({ hidden: !item.hidden })),
      button("删除", () => confirmDelete("删除这条内容？", "删除后不会再出现在公开页面。", async () => {
        await s.request(`${s.base}/items/${item.id}`, { method: "DELETE" });
        if (s.selected === item.topic_id) await loadItems(s);
      }), "button-quiet danger-text"));
    row.append(actions);
  }
  return row;
}

async function loadRuns(s) {
  if (!s || session !== s || !s.admin || !s.selected) return;
  const version = ++s.runsVersion;
  message("runsMessage", "");
  try {
    const runs = await s.request(`${s.base}/topics/${encodeURIComponent(s.selected)}/runs?limit=50`);
    if (session !== s || version !== s.runsVersion) return;
    const average = costPerItem(runs);
    const unit = average === "—" ? "" : ` · 有计费记录的成功采集平均每条新增 ${average}`;
    message("runsMessage", runs.length ? `最近 ${runs.length} 次${unit}` : "还没有运行记录");
    $("#runsBody").replaceChildren(...runs.map((run) => {
      const row = node("tr");
      const values = [
        `${formatTime(run.started_at, s.timezone)}${run.triggered_by === "manual" ? " 手动" : ""}`,
        statusText[run.status] || run.status,
        `${run.returned_count} / ${run.new_count} / ${run.dup_count} / ${run.dropped_count}`,
        `${run.input_tokens.toLocaleString()} / ${run.output_tokens.toLocaleString()}`,
        `${run.web_search_calls} / ${run.x_search_calls}`,
        run.cost_ticks > 0 ? `${cost(run.cost_ticks)} / ${costPerItem([run])}` : "—",
        run.finished_at ? `${Math.round((Date.parse(run.finished_at) - Date.parse(run.started_at)) / 1000)}s` : "…", run.error || "",
      ];
      row.append(...values.map((value, i) => node("td", i === 7 ? "error-cell" : "", value)));
      return row;
    }));
  } catch (error) {
    if (session === s && version === s.runsVersion) message("runsMessage", error.message);
  }
}

function openEditor(topic = null) {
  const s = session;
  if (!s) return;
  if (!topic && !s.admin && $("#newTopicButton").disabled) return;
  s.editing = topic;
  form.reset();
  message("topicFormMessage", "");
  $("#topicDialogTitle").textContent = topic ? "编辑主题" : "新建主题";
  $("#advancedSettings").open = false;
  $("#deleteTopicButton").classList.toggle("hidden", !topic);
  $("#copyUrlButton").classList.toggle("hidden", !s.admin || !topic);
  const minimum = updateEditorPlanState(s);
  const values = {
    name: "", brief: "", id: "", name_en: "", description: "", model: "", reasoning_effort: "low",
    window_start: 6, window_start_minute: 0, window_end: 24, max_items: 8, lookback_hours: 24, daily_run_cap: 24, sort_weight: 0,
    ...topic,
    interval_minutes: Math.max(minimum, topic?.interval_minutes || (s.admin ? 60 : minimum)),
  };
  for (const key of ["name", "brief", "id", "interval_minutes", ...publicFields, ...numericFields]) form.elements.namedItem(key).value = values[key];
  $("#windowStart").value = startTime(values);
  document.querySelectorAll("[data-news-only]").forEach((field) => { field.hidden = topic?.id === CATALOG_ID; });
  $("#topicId").readOnly = Boolean(topic);
  $("#topicEnabled").checked = topic?.enabled ?? true;
  $("#topicVisible").checked = topic?.visible ?? true;
  $("#scheduleTimezone").textContent = `排程时区：${s.timezone} · 结束早于开始表示运行到次日`;
  $("#weekdays").querySelectorAll("input").forEach((input) => { input.checked = (topic?.weekdays || [1, 2, 3, 4, 5]).includes(Number(input.value)); });
  if (s.admin) {
    markClean(s);
  } else {
    openDialog($("#topicDialog"));
    $("#topicName").focus();
  }
}

// Sort by field name so moving the textarea into its dialog doesn't count
// as a change. Repeated weekdays keep their order.
function snapshot() {
  const values = new URLSearchParams(new FormData(form));
  values.sort();
  return values.toString();
}

function markClean(s) {
  s.baseline = snapshot();
  s.dirty = false;
}

function leaveEditor(proceed) {
  const s = session;
  if (form.inert) return;
  if (!s.dirty) return proceed();
  const dialog = $("#unsavedDialog");
  dialog.returnValue = "cancel";
  dialog.addEventListener("close", () => {
    if (session !== s) return;
    if (dialog.returnValue === "discard") return proceed();
    picker(false);
    if (dialog.returnValue !== "save") return;
    showSection(s, "topics");
    saveTopic(s, proceed);
  }, { once: true });
  openDialog(dialog);
}

function saveTopic(s, proceed) {
  if (!s || form.inert || $("#saveTopicButton").disabled) return;
  if ($("#briefDialog").open) {
    closeDialog($("#briefDialog"));
    restoreBrief();
  }
  if (s.admin && s.editing && !s.dirty) return toast("没有需要保存的修改");
  if (s.admin && s.tab !== "settings") showTab(s, "settings");
  if (!form.checkValidity()) {
    if ($("#adminFields :invalid")) $("#advancedSettings").open = true;
    form.reportValidity();
    return;
  }
  const data = new FormData(form);
  const body = {
    name: data.get("name").trim(), brief: data.get("brief").trim(),
    interval_minutes: Number(data.get("interval_minutes")),
    enabled: data.has("enabled"), visible: data.has("visible"),
  };
  if (!body.name || !body.brief) return message("topicFormMessage", "请填写名称和关注方向");
  if (s.admin) {
    for (const key of publicFields) body[key] = data.get(key).trim();
    for (const key of numericFields) body[key] = Number(data.get(key));
    const [hour, minute] = String(data.get("window_start_time")).split(":").map(Number);
    body.window_start = hour;
    body.window_start_minute = minute || 0;
    body.weekdays = data.getAll("weekdays").map(Number);
    if (body.window_start === body.window_end || !body.weekdays.length) {
      $("#advancedSettings").open = true;
      return message("topicFormMessage", "开始和结束时间不能相同；结束早于开始表示跨午夜，并至少选择一天");
    }
    if (!s.editing && data.get("id").trim()) body.id = data.get("id").trim();
  }
  const topic = s.editing;
  if (!topic && !s.admin && s.user.plan !== "pro") {
    void s.account.promptUpgrade();
    return;
  }
  void withBusy($("#saveTopicButton"), "保存中…", async () => {
    message("topicFormMessage", "");
    form.inert = true;
    let saved;
    try {
      const path = `${s.base}/topics${topic ? `/${encodeURIComponent(topic.id)}` : ""}`;
      saved = await s.request(path, { method: topic ? "PATCH" : "POST", body });
    } catch (error) {
      if (session !== s) return;
      if (!topic && !s.admin && error.status === 403) return s.account.promptUpgrade();
      message("topicFormMessage", error.message);
      return;
    } finally {
      form.inert = false;
    }
    if (!s.admin) closeDialog($("#topicDialog"));
    if (s.admin && !topic) $("#topicSearch").value = $("#topicFilter").value = "";
    // Apply the saved row before refreshing. A failed status request must not
    // leave a new topic in create mode or reset an edit made during the reload.
    const index = s.topics.findIndex(t => t.id === saved.id);
    if (index < 0) s.topics.push(saved);
    else s.topics[index] = saved;
    if (s.admin && topic) {
      s.editing = saved;
      markClean(s);
      renderTopics(s);
    } else {
      selectTopic(s, saved.id);
    }
    toast(topic ? "主题已保存" : "主题已创建");
    proceed?.();
    await refresh(s);
    if (session === s && s.admin && s.selected === saved.id) revealTopic();
  });
}

function deleteTopic() {
  const s = session;
  const topic = s.editing;
  if (!topic || form.inert || $("#topicForm [aria-busy=true]")) return;
  confirmDelete("删除这个主题？", `“${topic.name}”及其全部内容和运行记录都会永久删除。`, async () => {
    await s.request(`${s.base}/topics/${encodeURIComponent(topic.id)}`, { method: "DELETE" });
    s.topics = s.topics.filter((entry) => entry.id !== topic.id);
    s.running.delete(topic.id);
    s.usage.topic_count = s.topics.length;
    s.account?.update();
    if (s.selected === topic.id) selectTopic(s, s.topics[0]?.id);
    else renderTopics(s);
    if (!s.admin) closeDialog($("#topicDialog"));
    toast("主题已删除");
    void refresh(s).catch(reportError);
  });
}

async function runTopic(s, topic) {
  if (session !== s || s.running.has(topic.id)) return;
  s.running.add(topic.id);
  renderTopics(s);
  try {
    await s.request(`${s.base}/topics/${encodeURIComponent(topic.id)}/run`, { method: "POST" });
  } catch (error) {
    if (session === s) { s.running.delete(topic.id); renderTopics(s); }
    throw error;
  }
  toast("抓取已开始，完成后会自动刷新");
  await refresh(s);
}

async function loadCatalog(s, version) {
  try {
    const data = await s.request("/api/admin/llm");
    if (session !== s || version !== s.itemsVersion) return;
    const shown = data.models.filter((model) => model.shown).length;
    const online = data.vendors.filter((vendor) => vendor.enabled && vendor.state === "active").length;
    const waiting = data.vendors.filter((vendor) => vendor.state === "candidate").length;
    $("#itemsMeta").textContent = `${online} 家在线${waiting ? ` · ${waiting} 家候选` : ""} · ${shown} 个模型展示中`;
    const rows = data.vendors.map((vendor) => renderVendor(s, vendor, data.models.filter((model) => model.vendor_id === vendor.id)));
    if (data.changes.length) rows.push(renderChanges(s, data.changes));
    $("#itemList").replaceChildren(...rows);
  } catch (error) {
    if (session === s && version === s.itemsVersion) message("itemsMessage", error.message);
  }
}

function catalogLink(text, url) {
  const href = safeUrl(url);
  const link = node(href ? "a" : "span", "", text);
  if (href) { link.href = href; link.target = "_blank"; link.rel = "noopener noreferrer"; }
  return link;
}

// Values come only from the providers' pages and providers join and leave on their own;
// the workspace can pause a provider or hide a model.
function renderVendor(s, vendor, models) {
  const listed = vendor.enabled && vendor.state === "active";
  const row = node("li", `item-row catalog-vendor${listed ? "" : " is-hidden"}`);
  const meta = node("div", "item-meta");
  meta.append(node("span", "", vendor.region === "cn" ? "国内" : "海外"),
    node("span", "", vendor.enabled ? vendorStates[vendor.state] || vendor.state : "已暂停"));
  if (vendor.origin === "discovered") meta.append(node("span", "", "自动发现"));
  if (vendor.state === "active") meta.append(node("span", "", `${vendor.models} 个模型`));
  meta.append(node("span", "", vendor.verified_at ? `核验于 ${formatTime(vendor.verified_at, s.timezone)}`
    : vendor.checked_at ? `尝试于 ${formatTime(vendor.checked_at, s.timezone)}` : "尚未读取"));
  if (vendor.held_since) meta.append(node("span", "", `暂缓下线自 ${formatTime(vendor.held_since, s.timezone)}`));
  const title = node("strong");
  title.append(catalogLink(vendor.name, vendor.homepage));
  row.append(title, meta);
  if (vendor.error) row.append(node("p", "catalog-error", vendor.error));
  const sources = node("ul", "catalog-sources");
  for (const source of vendor.sources) {
    const item = node("li");
    const state = source.error ? `失败 ${source.failures} 次：${source.error}`
      : source.checked_at ? `检查于 ${formatTime(source.checked_at, s.timezone)}${source.changed_at ? ` · 内容更新于 ${formatTime(source.changed_at, s.timezone)}` : ""}` : "尚未检查";
    item.append(catalogLink(`${sourceKinds[source.kind] || source.kind}${source.currency ? ` · ${source.currency}` : ""}`, source.url),
      node("span", source.error ? "catalog-error" : "muted", state));
    sources.append(item);
  }
  if (!vendor.sources.length) sources.append(node("li", "muted", "尚未登记官方页面"));
  row.append(sources);
  if (models.length) {
    const details = node("details", "catalog-models");
    details.append(node("summary", "", `模型（${models.length}）`));
    const list = node("ul");
    for (const model of models) {
      const item = node("li", model.shown ? "" : "is-hidden");
      const state = model.removed_at ? " · 已下线" : model.hidden ? " · 已隐藏" : model.shown ? "" : " · 未展示（旧版本或无价格）";
      const label = node("span", "", `${model.model_id} · ${model.name}${state}`);
      item.append(label);
      if (!model.removed_at) {
        item.append(button(model.hidden ? "显示" : "隐藏", async () => {
          await s.request(`/api/admin/llm/models/${encodeURIComponent(model.vendor_id)}/${encodeURIComponent(model.model_id)}`, { method: "PATCH", body: { hidden: !model.hidden } });
          await loadItems(s);
        }));
      }
      list.append(item);
    }
    details.append(list);
    row.append(details);
  }
  const actions = node("div", "item-actions");
  actions.append(button(vendor.enabled ? "暂停该服务商" : "启用该服务商", async () => {
    await s.request(`/api/admin/llm/vendors/${encodeURIComponent(vendor.id)}`, { method: "PATCH", body: { enabled: !vendor.enabled } });
    await loadItems(s);
  }));
  row.append(actions);
  return row;
}

function renderChanges(s, changes) {
  const row = node("li", "item-row");
  const list = node("ul", "catalog-sources");
  for (const change of changes) {
    const subject = change.model_id ? `${change.vendor_id} · ${change.model_id}` : change.vendor_id;
    list.append(node("li", "", `${formatTime(change.detected_at, s.timezone)} · ${changeKinds[change.kind] || change.kind} · ${subject}`));
  }
  row.append(catalogLink("最近变化 ↗", "/llm"), list);
  return row;
}
