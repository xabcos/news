import { $, node, cost, formatTime, openDialog } from "./ui.js";

// Include zero-yield runs in the cost, and omit runs with no reported price.
export function costPerItem(runs) {
  let ticks = 0, items = 0;
  for (const run of runs) {
    if (run.status !== "ok" || !(run.cost_ticks > 0)) continue;
    ticks += run.cost_ticks;
    items += run.new_count;
  }
  if (!items) return "—";
  const usd = ticks * 1e-10 / items;
  return usd < 0.0001 ? "<$0.0001" : "$" + usd.toFixed(4);
}

// Keep only the last location, never the editor's contents. A different account
// or a private browser without storage starts on the first topic.
function remember(s) {
  try {
    sessionStorage.setItem(`news.workspace.${s.user.id}`, JSON.stringify({
      section: s.section, topic: s.selected, tab: s.tab,
    }));
  } catch { /* Storage can be disabled. */ }
}

function mark(nav, key, value) {
  for (const button of $(nav).children) {
    if (button.dataset[key] === value) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
}

// The personal editor stays in its dialog. Administrators use the same controls
// and validation in the detail pane, with Save always in reach.
export function setupWorkspace(s) {
  $("#appView").classList.toggle("admin", s.admin);
  $(s.admin ? "#settingsPanel" : "#topicDialog").append($("#topicForm"));
  $(s.admin ? "#topicActions" : "#topicFooter").append($("#saveTopicButton"));
  if (s.admin) {
    $(".profile-panel").append($("#keyBox"));
    $("#topicTabs").after($("#topicFormMessage"));
  } else {
    $("#penNameForm").after($("#keyBox"));
    $("#topicFooter").before($("#topicFormMessage"));
  }
  $("#adminFields").disabled = !s.admin;
  $("#topicSort").disabled = !s.admin;
  $("#profileEmail").textContent = s.admin ? s.user.email : "";
  $("#topicSearch").value = $("#topicFilter").value = "";
  $("#topicArea").classList.remove("choosing");
  for (const page of document.querySelectorAll("[data-page]")) page.hidden = false;
  if (!s.admin) return;

  let last;
  try { last = JSON.parse(sessionStorage.getItem(`news.workspace.${s.user.id}`)); } catch { /* Start fresh. */ }
  const sections = Array.from($("#workspaceNav").children, button => button.dataset.section);
  s.tab = ["items", "runs"].includes(last?.tab) ? last.tab : "settings";
  s.selected = last?.topic;
  $("#addTopic").disabled = true;
  $("#topicHeader").hidden = true;
  for (const id of ["settingsPanel", "runsPanel", "contentPanel"]) $(`#${id}`).hidden = true;
  showSection(s, sections.includes(last?.section) ? last.section : "topics");
}

export function showSection(s, section) {
  s.section = section;
  mark("#workspaceNav", "section", section);
  for (const page of document.querySelectorAll("[data-page]")) page.hidden = page.dataset.page !== section;
  remember(s);
}

export function showTab(s, tab) {
  s.tab = tab;
  mark("#topicTabs", "tab", tab);
  $("#topicTabs").hidden = !s.selected;
  $("#settingsPanel").hidden = tab !== "settings";
  $("#contentPanel").hidden = tab !== "items";
  $("#runsPanel").hidden = tab !== "runs";
  $("#topicBody").scrollTop = 0;
  remember(s);
}

export function picker(open) {
  $("#topicArea").classList.toggle("choosing", open);
  if (open) {
    revealTopic();
    $("#topicSearch").focus();
  } else if ($("#openPicker").offsetWidth) $("#openPicker").focus();
}

export function revealTopic() {
  $("#topicList [aria-current]")?.scrollIntoView({ block: "nearest" });
}

function stateOf(s, topic) {
  if (!topic.enabled) return "paused";
  if (s.running.has(topic.id)) return "running";
  return topic.last_status || "ok";
}

// English titles use styled Unicode letters, e.g. 𝑱𝒐𝒃𝒔 should match "jobs".
const normalize = value => value.normalize("NFKC").toLowerCase();
const states = { running: "抓取中", failed: "失败", paused: "暂停", interrupted: "中断" };

export function renderSidebar(s) {
  const query = normalize($("#topicSearch").value.trim());
  const filter = $("#topicFilter").value;
  const rows = [];
  const fixed = !query && !filter && s.articlesWeight !== undefined;
  let marker = 0;
  for (const topic of s.topics) {
    const state = stateOf(s, topic);
    if (filter && (filter === "hidden" ? topic.visible : state !== filter)) continue;
    if (query && ![topic.name, topic.name_en, topic.id].some(name => normalize(name).includes(query))) continue;
    if (fixed && topic.sort_weight <= s.articlesWeight) marker++;
    const row = node("li");
    const button = node("button", "topic-select");
    button.type = "button";
    button.dataset.id = topic.id;
    if (topic.id === s.selected) button.setAttribute("aria-current", "true");
    const meta = states[state]
      || (!topic.visible ? "隐藏" : topic.interval_minutes === 1440 ? "每天" : `${topic.interval_minutes} 分钟`);
    button.title = `${topic.name} · ${topic.id} · 权重 ${topic.sort_weight}${topic.visible ? "" : " · 前台隐藏"}`;
    button.append(node("span", `dot ${state}`), node("strong", "", topic.name), node("span", "topic-meta", meta));
    row.append(button);
    rows.push(row);
  }
  if (fixed && rows.length) {
    const label = node("li", "topic-fixed", `调研 · 分享 · 时代 · 追踪   ·   ${s.articlesWeight}`);
    label.title = `固定权重 ${s.articlesWeight}，同权重主题排在前面。文娱、数码跟随各自最靠前的公开主题。`;
    rows.splice(marker, 0, label);
  }
  const list = $("#topicList");
  const focused = list.contains(document.activeElement) && document.activeElement.dataset.id;
  list.replaceChildren(...rows);
  if (focused) $(`[data-id="${CSS.escape(focused)}"]`, list)?.focus({ preventScroll: true });
  $("#topicsMessage").classList.toggle("hidden", Boolean(rows.length));
  $("#topicsMessage").textContent = s.topics.length ? "没有匹配的主题" : "暂无主题";
  $("#topicCount").textContent = query || filter ? `${rows.length}/${s.topics.length}` : s.topics.length;
  $("#addTopic").disabled = !s.initialized;
  $("#adminStats").textContent = `今日 ${s.today.runs} 次 · ${cost(s.today.cost_ticks)}`;
  $("#userStats").textContent = `近 7 天活跃 ${s.users?.active_7d ?? 0} 人 · 注册 ${s.users?.registered ?? 0} 人`;
}

export function renderHeader(s) {
  const topic = s.topics.find(t => t.id === s.selected);
  const running = topic && s.running.has(topic.id);
  const name = topic?.name || s.editing?.name || "新建主题";
  $("#topicHeader").hidden = false;
  $("#selectedName").textContent = [name, topic?.name_en].filter(Boolean).join("  ");
  $("#openPicker").textContent = name;
  $("#openPicker").setAttribute("aria-label", `${name}，切换主题`);
  const detail = !topic ? "" : running ? "正在抓取" : !topic.enabled ? "已暂停"
    : topic.next_run_at ? `下次 ${formatTime(topic.next_run_at, s.timezone)}` : "等待排程";
  $("#selectedMeta").textContent = [
    s.dirty && "未保存", s.selected && !topic && "主题已删除", detail,
    topic?.last_status === "failed" && !running && "上次失败", topic && !topic.visible && "前台隐藏",
  ].filter(Boolean).join(" · ");
  $("#resetTopic").hidden = topic ? !s.dirty : !s.topics.length;
  $("#resetTopic").textContent = topic ? "撤销" : "取消";
  $("#runTopic").hidden = !topic;
  $("#runTopic").disabled = !topic?.enabled || running || s.dirty;
  $("#runTopic").title = s.dirty ? "请先保存修改" : "";
  $("#runTopic").textContent = running ? "抓取中" : "抓取";
  if (!$("#saveTopicButton").hasAttribute("aria-busy")) $("#saveTopicButton").disabled = Boolean(s.selected && !topic);
}

// The same textarea stays associated with topicForm while a dialog gives it
// the full viewport and native focus trapping, including Escape to return.
export function expandBrief() {
  const dialog = $("#briefDialog");
  $("#briefTitle").textContent = `${$("#topicName").value || "新建主题"} · 关注方向`;
  dialog.append($("#topicBrief"));
  openDialog(dialog);
  $("#topicBrief").focus();
}
