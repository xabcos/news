(() => {
  "use strict";

  const preview = "/api/admin/preview";
  const DWELL = 12000; // milliseconds each photograph stays while a viewer plays, unless it says
  const role = () => document.cookie.split(";").map((part) => part.trim())
    .find((part) => part.startsWith("news_role="))?.slice("news_role=".length) || "";
  // Pages carry only public addresses; whatever their scripts read goes through here, so an
  // administrator reads the preview, which also holds what readers can't see yet.
  const readPath = (path) => role() === "admin" && !path.startsWith(preview) ? `${preview}${path}` : path;

  // 收藏. A reader keeps a story with the bookmark on its card or its page. The account holds
  // what is kept, and a page, the same for everyone, learns it from /api. What a reader marks
  // before signing in waits in this browser and is kept once they have.
  const WAITING = "news.saved";
  const english = document.documentElement.lang === "en";
  const BOOKMARK = '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" aria-hidden="true"><path d="M19 21l-7-5-7 5V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z"/></svg>';
  const bookmarkIcon = document.createElement("template");
  bookmarkIcon.innerHTML = BOOKMARK;
  const waiting = () => {
    try { return JSON.parse(localStorage.getItem(WAITING)) || []; } catch { return []; }
  };
  const kept = new Set(waiting());
  const store = (id, on) => fetch(`/api/me/bookmarks/${id}`, { method: on ? "PUT" : "DELETE" }).catch(() => null);
  // Marks whether its story is kept, on every switch or on those for the story `id`.
  const mark = (id) => {
    for (const button of document.querySelectorAll(id ? `button[data-bookmark="${id}"]` : "button[data-bookmark]")) {
      button.setAttribute("aria-pressed", String(kept.has(button.dataset.bookmark)));
    }
  };
  const dress = (button) => {
    button.replaceChildren(bookmarkIcon.content.cloneNode(true));
    button.title = english ? "Save" : "收藏";
    button.setAttribute("aria-label", button.title);
    button.setAttribute("aria-pressed", String(kept.has(button.dataset.bookmark)));
    return button;
  };

  // A line at the foot of the page that leaves by itself, with the way in when signing in helps.
  let note = null;
  function tell(text, signIn = "") {
    note ||= document.body.appendChild(Object.assign(document.createElement("div"), { className: "note" }));
    note.setAttribute("role", "status");
    note.replaceChildren(text, ...(signIn ? [Object.assign(document.createElement("a"), { href: "/me/", textContent: signIn })] : []));
    note.hidden = false;
    clearTimeout(note.timer);
    note.timer = setTimeout(() => { note.hidden = true; }, 5000);
  }

  // What the account keeps, once it is known; a mark made sooner waits for it.
  let known = Promise.resolve();

  // The mark changes at once and settles on the server's answer.
  async function toggle(id) {
    await known;
    const on = !kept.has(id);
    const keep = (on) => {
      kept[on ? "add" : "delete"](id);
      mark(id);
    };
    keep(on);
    const answer = role() ? await store(id, on) : { status: 401 };
    if (answer?.ok) return;
    if (answer?.status === 401) {
      // Nobody is signed in, or no longer: the mark waits here.
      const ids = waiting().filter((other) => other !== id).concat(on ? id : []).slice(-50);
      try { localStorage.setItem(WAITING, JSON.stringify(ids)); } catch { /* It lasts while the page does. */ }
      if (on) tell(english ? "Sign in to keep it; it waits on this device meanwhile." : "登录后存进收藏，这条先帮你留着。", english ? "Sign in" : "登录");
      return;
    }
    keep(!on);
    const told = await answer?.json().catch(() => null);
    tell(told?.error?.message || (english ? "Couldn't save it. Try again." : "没有存上，请重试。"));
  }

  function bookmarks() {
    document.querySelectorAll("button[data-bookmark]").forEach(dress);
    document.addEventListener("click", (event) => {
      const button = event.target.closest("button[data-bookmark]");
      if (button) toggle(button.dataset.bookmark);
    });
    if (role()) known = account();
  }

  async function account() {
    const waited = waiting();
    const answers = await Promise.all(waited.map((id) => store(id, true)));
    // Kept, gone meanwhile, or the account is full: the rest wait for another visit.
    const left = waited.filter((_, index) => !(answers[index]?.ok || [404, 409].includes(answers[index]?.status)));
    if (waited.length) {
      try { localStorage.setItem(WAITING, JSON.stringify(left)); } catch { /* Keeping them again changes nothing. */ }
    }
    const answer = await fetch("/api/me/bookmarks/ids").catch(() => null);
    if (!answer?.ok) return;
    for (const id of (await answer.json()).ids) kept.add(id);
    mark();
  }

  const label = (zh, en) => english ? en : zh;
  const normalize = text => text.normalize("NFKC").toLowerCase();
  const element = (tag, className, text = "") => Object.assign(document.createElement(tag), { className, textContent: text });
  const directoryTitle = label("全部栏目", "All sections");

  function sectionId(tab) {
    const url = new URL(tab.href);
    return url.searchParams.get("topic") || url.pathname.slice(1) || "all";
  }

  // On desktop, reserve space for the shortcuts and current section first.
  function fitDesktopTabs(tabs, pinned, current) {
    const reserved = [], optional = [];
    for (const [index, tab] of Array.from(tabs.children).entries()) {
      const keep = pinned.has(tab) || tab === current;
      tab.hidden = !keep && index >= 12;
      if (!tab.hidden) (keep ? reserved : optional).push(tab);
    }
    if (!optional.length) return;
    const gap = parseFloat(getComputedStyle(tabs).columnGap) || 0;
    const width = tab => tab.getBoundingClientRect().width + gap;
    let room = tabs.clientWidth + gap;
    for (const tab of reserved) room -= width(tab);
    // Read all widths together before hiding links that don't fit.
    const widths = optional.map(width);
    optional.forEach((tab, i) => {
      room -= widths[i];
      tab.hidden = room < 0;
    });
  }

  // Read the live tabs when opening. The original links remain in their editorial
  // order for horizontal swipes, personal topics and the feed's in-place navigation.
  function directory(bar, compact) {
    const tabs = bar.querySelector(".tabs");
    const tools = bar.querySelector(".tools");
    const links = Array.from(tools.children);
    const trigger = element("button", "directory-button");
    trigger.setAttribute("aria-haspopup", "dialog");
    trigger.setAttribute("aria-expanded", "false");
    tools.prepend(trigger);
    bar.classList.add("has-directory");

    const dialog = element("dialog", "directory");
    dialog.setAttribute("aria-label", directoryTitle);
    const search = element("input", "directory-search");
    search.type = "search";
    search.placeholder = label("搜索栏目", "Find a section");
    search.setAttribute("aria-label", search.placeholder);
    search.autocomplete = "off";
    const close = element("button", "button button-quiet", label("关闭", "Close"));
    const head = element("div", "directory-head");
    head.tabIndex = -1;
    head.append(element("h2", "", directoryTitle), search, close);
    const actions = element("div", "directory-actions");
    const grid = element("div", "directory-grid");
    const empty = element("p", "muted", label("没有匹配的栏目", "No matching sections"));
    empty.setAttribute("role", "status");
    dialog.append(head, actions, grid, empty);
    bar.append(dialog);

    const groups = [
      [label("新闻与动态", "News"), ["all", "insight", "x", "buzz", "p", "china-ai", "overseas-ai", "events"]],
      [label("科技与产业", "Technology"), ["jobs", "gossip", "security", "maker", "github", "frontier", "gadgets", "llm"]],
      [label("专题与阅读", "Features"), ["research", "articles", "people", "tracker", "reads", "travel", "culture"]],
      [label("实践与工具", "Practice & tools"), ["cases", "biz", "issues", "agents"]],
      [label("其他栏目", "More"), []],
      [label("我的主题", "My topics"), []],
    ];
    function render() {
      const query = normalize(search.value.trim());
      const sections = groups.map(([name]) => {
        const section = element("section", "");
        section.append(element("h3", "", name));
        return section;
      });
      for (const tab of tabs.children) {
        const id = sectionId(tab);
        const name = id === "all" ? label("全部新闻", "All news")
          : id === "insight" ? label("AI 日报", "AI daily") : tab.textContent;
        if (query && !normalize(`${name} ${tab.textContent} ${id}`).includes(query)) continue;
        const link = element("a", normalize(name).length > 10 ? "long" : "", name);
        link.href = tab.href;
        if (tab.hasAttribute("aria-current")) link.setAttribute("aria-current", "page");
        link.addEventListener("click", event => {
          if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
          event.preventDefault();
          dialog.close();
          tab.click();
        });
        const index = groups.findIndex(([, ids]) => ids.includes(id));
        const section = "own" in tab.dataset ? sections.at(-1) : index < 0 ? sections.at(-2) : sections[index];
        section.append(link);
      }
      grid.replaceChildren(...sections.filter(section => section.childElementCount > 1));
      empty.hidden = Boolean(grid.childElementCount);
    }
    trigger.addEventListener("click", () => {
      search.value = "";
      render();
      // On phones a search field taking focus would cover the sections with a keyboard.
      head.autofocus = compact.matches;
      search.autofocus = !compact.matches;
      dialog.showModal();
      dialog.scrollTop = 0;
      trigger.setAttribute("aria-expanded", "true");
    });
    search.addEventListener("input", render);
    search.addEventListener("keydown", event => {
      if (event.key !== "Enter" || event.isComposing) return;
      event.preventDefault();
      grid.querySelector("a")?.click();
    });
    close.addEventListener("click", () => dialog.close());
    dialog.addEventListener("click", event => {
      const r = dialog.getBoundingClientRect();
      if (event.target === dialog && (event.clientX < r.left || event.clientX > r.right || event.clientY < r.top || event.clientY > r.bottom)) dialog.close();
    });
    dialog.addEventListener("close", () => trigger.setAttribute("aria-expanded", "false"));
    let pinned, currentHref;
    function sync(resized = false) {
      const current = tabs.querySelector('[aria-current="true"]');
      const saved = bar.querySelector('.saved-link[aria-current="true"]');
      const name = saved?.title || (current === tabs.firstElementChild ? "" : current?.textContent);
      trigger.setAttribute("aria-label", name ? `${name} · ${directoryTitle}` : directoryTitle);
      if (!compact.matches) {
        pinned ??= new Set(Array.from(tabs.children).filter(tab =>
          ["people", "tracker", "travel"].includes(sectionId(tab))));
        fitDesktopTabs(tabs, pinned, current);
      } else if (current && (resized || current.href !== currentHref)) {
        // A feed refresh may mark the same tab again while the reader browses the strip.
        const strip = tabs.getBoundingClientRect(), tab = current.getBoundingClientRect();
        if (tab.left < strip.left) tabs.scrollLeft += tab.left - strip.left;
        else if (tab.right > strip.right) tabs.scrollLeft += tab.right - strip.right;
      }
      currentHref = current?.href;
      if (dialog.open) render();
    }
    function layout() {
      // Move the live links so the feed can keep updating the language and saved state.
      (compact.matches ? actions : tools).append(...links);
      trigger.textContent = compact.matches ? "" : directoryTitle;
      if (compact.matches) {
        bar.classList.remove("is-hidden");
        for (const tab of tabs.children) tab.hidden = false;
      }
      sync(true);
    }
    // Some sections open a new document. Carry the strip position across that navigation.
    const offsetKey = "news.tabs.scrollLeft";
    if (compact.matches) {
      try {
        const left = sessionStorage.getItem(offsetKey);
        if (left !== null) tabs.scrollLeft = Number(left);
      } catch { /* The active tab is enough when storage is unavailable. */ }
    }
    window.addEventListener("pagehide", () => {
      if (!compact.matches) return;
      try { sessionStorage.setItem(offsetKey, tabs.scrollLeft); } catch { /* Optional. */ }
    });
    new ResizeObserver(() => sync(true)).observe(tabs);
    new MutationObserver(() => sync()).observe(bar, { subtree: true, attributeFilter: ["aria-current"] });
    compact.addEventListener("change", layout);
    layout();
  }

  function jumpTo(heading) {
    heading.tabIndex = -1;
    heading.focus({ preventScroll: true });
    heading.scrollIntoView({ block: "start", behavior: "instant" });
  }

  // Articles and the daily share an outline. There is at most one per page, even
  // when the news feed replaces a daily without a full navigation.
  let trackSection;
  function contents(after, headings) {
    if (headings.length < 3) return;
    const wide = matchMedia("(min-width: 80rem)");
    const box = element("details", "contents");
    const title = label("本文目录", "Contents");
    const summary = element("summary", "", title);
    summary.append(element("span", "muted", label(`${headings.length} 节`, `${headings.length} sections`)));
    const nav = element("nav", "");
    nav.setAttribute("aria-label", title);
    box.append(summary, nav);
    const targets = Array.from(headings);
    const links = targets.map(heading => {
      const link = element("button", "", heading.textContent);
      link.addEventListener("click", () => {
        if (!wide.matches) box.open = false;
        jumpTo(heading);
      });
      nav.append(link);
      return link;
    });
    let selected = -1;
    let expanded;
    trackSection = () => {
      if (!after.isConnected) { trackSection = null; return; }
      if (wide.matches !== expanded) {
        if (wide.matches) after.parentElement.prepend(box);
        else after.after(box);
        box.open = expanded = wide.matches;
      }
      if (!box.open) return;
      const next = targets.findLastIndex(h => h.getBoundingClientRect().top <= window.innerHeight * .25);
      if (selected === next) return;
      links[selected]?.removeAttribute("aria-current");
      selected = next;
      const current = links[next];
      if (current) {
        current.setAttribute("aria-current", "location");
        if (current.offsetTop < nav.scrollTop || current.offsetTop + current.offsetHeight > nav.scrollTop + nav.clientHeight) {
          nav.scrollTop = current.offsetTop - nav.clientHeight / 2;
        }
      }
    };
    trackSection();
    box.addEventListener("toggle", () => trackSection?.());
  }

  // Shared by the news feed and server-rendered public pages.
  window.PublicPage = {
    role,
    readPath,
    contents,
    jumpTo,
    // Set the loading policy before assigning src, even on detached cards.
    image(src, alt, { lead = false, width, height } = {}) {
      const image = width && height ? new Image(width, height) : new Image();
      image.alt = alt;
      image.loading = lead ? "eager" : "lazy";
      if (lead) image.fetchPriority = "high";
      image.decoding = "async";
      image.referrerPolicy = "no-referrer";
      image.src = src;
      return image;
    },
    // Settles once the account's bookmarks are known, those that waited in this browser kept.
    get bookmarksKnown() { return known; },
    // 收藏's switch for the story `id`, as a card carries it.
    bookmark(id) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "bookmark";
      button.dataset.bookmark = id;
      return dress(button);
    },
    // An external link opened in a new tab, or null for anything but plain http(s).
    link(url, label, title = "") {
      try {
        const parsed = new URL(url);
        if (!["http:", "https:"].includes(parsed.protocol) || parsed.username || parsed.password) return null;
        const link = document.createElement("a");
        link.href = parsed.href;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        link.title = title;
        link.textContent = label;
        return link;
      } catch {
        return null;
      }
    },

    // Lets a photograph viewer play by itself. A photograph's time runs once it is on screen
    // in a visible page, drawn as a line along the top, and the screen stays awake meanwhile;
    // the one `ahead()` names loads in the background. `next()` shows the following
    // photograph and returns nothing at the end, which stops the play. The button, Space and
    // a tap on the photograph switch it, and closing stops it. The viewer calls `shown()`
    // whenever it changes the photograph. Each photograph stays `dwell` milliseconds.
    autoplay({ dialog, image, next, ahead, names, dwell = DWELL }) {
      const progress = document.createElement("div");
      progress.className = "play-progress";
      const button = document.createElement("button");
      button.type = "button";
      button.className = "viewer-button play-button";
      dialog.prepend(progress, button);
      let playing = false;
      let walk = null;
      let lock = null;
      const advance = () => next() || toggle(false);
      const shown = () => {
        const name = names()[playing ? "pause" : "play"];
        button.setAttribute("aria-label", name);
        button.title = name;
        walk?.cancel();
        if (!playing || !image.complete || document.hidden) return;
        if (!image.naturalWidth) return advance(); // a photograph that failed is passed by
        walk = progress.animate({ transform: ["scaleX(0)", "scaleX(1)"] }, dwell);
        walk.onfinish = advance;
      };
      function toggle(on = !playing) {
        playing = on;
        dialog.classList.toggle("is-playing", on);
        // Each start takes a fresh wake lock; one still on its way is let go when it arrives.
        lock?.then((held) => held?.release());
        lock = on ? navigator.wakeLock?.request("screen").catch(() => null) : null;
        shown();
      }
      button.addEventListener("click", () => toggle());
      image.addEventListener("click", () => toggle());
      image.addEventListener("load", () => {
        image.animate({ opacity: [0, 1] }, 400);
        shown();
        const url = ahead();
        if (!url) return;
        const following = new Image();
        following.referrerPolicy = "no-referrer";
        following.src = url;
        following.decode().catch(() => {});
      });
      image.addEventListener("error", shown);
      dialog.addEventListener("keydown", (event) => {
        if (event.key !== " " || event.target !== dialog) return;
        event.preventDefault();
        toggle();
      });
      dialog.addEventListener("close", () => toggle(false));
      // The browser takes the wake lock back while the page is hidden; coming back takes a
      // new one and gives the photograph its time again.
      document.addEventListener("visibilitychange", () => playing && toggle(true));
      return { toggle, shown };
    },

    // A photograph viewer over the page: close, previous and next buttons, the arrow keys, a
    // swipe on `frame`, a click beside the photograph to close it, and play. `step(offset)`
    // shows the photograph that many places away and returns it, or nothing at either end;
    // `neighbor(offset)` only finds it. Cards that load into `root` behind the open viewer
    // bring its next arrow back.
    viewer({ className = "", frame, image, root, step, neighbor, ahead, names, dwell }) {
      const dialog = document.createElement("dialog");
      dialog.className = `viewer ${className}`.trim();
      dialog.tabIndex = -1;
      image.classList.add("viewer-image");
      image.decoding = "async";
      image.referrerPolicy = "no-referrer";
      const button = (label, kind, action) => {
        const node = document.createElement("button");
        node.type = "button";
        node.className = `viewer-button viewer-${kind}`;
        node.textContent = label;
        node.addEventListener("click", action);
        return node;
      };
      const close = button("×", "close", () => dialog.close());
      const previous = button("‹", "previous", () => step(-1));
      const next = button("›", "next", () => step(1));
      dialog.append(frame, close, previous, next);
      dialog.addEventListener("close", () => document.body.classList.remove("dialog-open"));
      dialog.addEventListener("click", (event) => {
        if (event.target === dialog || event.target === frame) dialog.close();
      });
      dialog.addEventListener("keydown", (event) => {
        if (event.key === "ArrowLeft") step(-1);
        else if (event.key === "ArrowRight") step(1);
      });
      new MutationObserver(() => { if (dialog.open) next.disabled = !neighbor(1); })
        .observe(root, { childList: true, subtree: true });
      const play = window.PublicPage.autoplay({
        dialog, image, next: () => step(1), ahead, names, dwell,
      });
      // A horizontal swipe on the photograph turns the page on touch screens.
      let start = null;
      frame.addEventListener("pointerdown", (event) => {
        start = event.isPrimary ? { x: event.clientX, y: event.clientY } : null;
      });
      frame.addEventListener("pointercancel", () => { start = null; });
      frame.addEventListener("pointerup", (event) => {
        if (!start) return;
        const dx = event.clientX - start.x;
        const dy = event.clientY - start.y;
        start = null;
        if (Math.abs(dx) >= 48 && Math.abs(dx) > Math.abs(dy) * 1.2) step(dx < 0 ? 1 : -1);
      });
      document.body.append(dialog);
      return {
        play,
        // Opens the viewer and tells whether it was closed until now.
        open() {
          document.body.classList.add("dialog-open");
          if (dialog.open) return false;
          dialog.showModal();
          // Focus the viewer itself: the arrow keys work at once and no button shows a ring.
          dialog.focus();
          return true;
        },
        // After a photograph is put in place: its time, the arrows and their names. The page
        // follows behind, so closing returns to `card` and endless scrolling keeps loading.
        shown(card) {
          play.shown();
          previous.disabled = !neighbor(-1);
          next.disabled = !neighbor(1);
          const label = names();
          for (const [control, name] of [[close, label.close], [previous, label.previous], [next, label.next]]) {
            control.setAttribute("aria-label", name);
            control.title = name;
          }
          card.scrollIntoView({ block: "nearest", behavior: "instant" });
        },
      };
    },

    // Handbook chapters already have their own navigation.
    page() {
      window.PublicPage.init();
      const heading = document.querySelector(".read-heading");
      if (heading && !heading.closest(".handbook-layout")) {
        contents(heading, document.querySelectorAll(".read-body h2"));
      }
    },

    init({ canSwipe = () => true } = {}) {
      bookmarks();
      const topbar = document.querySelector(".topbar");
      const mobile = window.matchMedia("(max-width: 768px)");
      directory(topbar, mobile);
      const backToTop = document.querySelector("#backToTop");
      let last = window.scrollY;
      let visible = false;
      let anchor = last;
      const update = () => {
        const y = Math.max(0, window.scrollY);
        if (!mobile.matches && (y <= 48 || Math.abs(y - last) > 4)) {
          topbar.classList.toggle("is-hidden", y > last && y > 48);
        }
        anchor = visible ? Math.min(anchor, y) : Math.max(anchor, y);
        if (y <= 100) {
          visible = false;
          anchor = y;
        } else if (Math.abs(y - anchor) >= 8) {
          visible = y < anchor && y > window.innerHeight;
          anchor = y;
        }
        backToTop.classList.toggle("is-visible", visible);
        last = y;
        trackSection?.();
      };
      window.addEventListener("scroll", update, { passive: true });
      window.addEventListener("resize", update);
      window.addEventListener("pageshow", update);
      backToTop.addEventListener("click", () => {
        topbar.classList.remove("is-hidden");
        topbar.querySelector(".brand").focus({ preventScroll: true });
        window.scrollTo({ top: 0, behavior: "auto" });
      });
      update();

      let gesture = null;
      let suppressClickUntil = 0;
      document.addEventListener("pointerdown", (event) => {
        if (event.isPrimary) suppressClickUntil = 0;
        else gesture = null;
      }, true);
      document.querySelector(".shell").addEventListener("pointerdown", (event) => {
        gesture = null;
        if (!event.isPrimary || event.pointerType !== "touch" || !mobile.matches
          || event.target.closest("button, input, textarea, select, [contenteditable], pre, table")
          || !window.getSelection().isCollapsed || !canSwipe(event.target)) return;
        // Leave any horizontally scrollable content to the browser.
        for (let node = event.target; node && !node.matches(".shell"); node = node.parentElement) {
          if (node.scrollWidth > node.clientWidth + 1 && /auto|scroll/.test(getComputedStyle(node).overflowX)) return;
        }
        gesture = { id: event.pointerId, x: event.clientX, y: event.clientY };
      }, { passive: true });
      window.addEventListener("pointerup", (event) => {
        if (!gesture || event.pointerId !== gesture.id) return;
        const { x, y } = gesture;
        gesture = null;
        const dx = event.clientX - x;
        const dy = event.clientY - y;
        if (Math.abs(dx) < 48 || Math.abs(dx) <= Math.abs(dy) * 1.2 || !window.getSelection().isCollapsed) return;
        // A catalogue section's collections take the swipe first; past either end it moves on to
        // the neighbouring topic, and coming back from the right enters the last collection.
        const offset = dx < 0 ? 1 : -1;
        const current = (tabs) => tabs.findIndex((tab) => tab.getAttribute("aria-current") === "true");
        const collections = [...document.querySelectorAll(".catalog-tabs a")];
        let target = collections[current(collections) + offset];
        if (!target) {
          const tabs = [...topbar.querySelectorAll(".tab")];
          const at = current(tabs);
          if (at < 0 || tabs.length < 2) return;
          target = tabs[(at + offset + tabs.length) % tabs.length];
        }
        topbar.classList.remove("is-hidden");
        document.scrollingElement.scrollTop = 0;
        if (offset < 0 && target.dataset.last) location.assign(target.dataset.last);
        else target.click();
        suppressClickUntil = performance.now() + 500;
      }, { passive: true });
      window.addEventListener("pointercancel", () => { gesture = null; }, { passive: true });
      document.addEventListener("click", (event) => {
        if (!suppressClickUntil || performance.now() > suppressClickUntil || event.detail === 0) return;
        suppressClickUntil = 0;
        event.preventDefault();
        event.stopPropagation();
      }, true);
    },
  };
})();
