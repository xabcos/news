"use strict";

PublicPage.page();

const english = document.documentElement.lang === "en";

(() => {
  const toolbar = document.querySelector(".llm-toolbar");
  const catalog = document.querySelector(".llm-catalog");
  if (!toolbar || !catalog) return;
  const vendors = [...catalog.querySelectorAll(".llm-vendor")];
  const search = toolbar.querySelector(".llm-search");
  const filters = [...toolbar.querySelectorAll("[data-region], [data-category]")];
  const jump = toolbar.querySelector(".llm-jump");
  for (const vendor of vendors) jump.add(new Option(vendor.querySelector("h2").textContent, vendor.id));
  jump.addEventListener("change", () => {
    const vendor = vendors.find(v => v.id === jump.value);
    jump.selectedIndex = 0;
    if (vendor && !vendor.hidden) PublicPage.jumpTo(vendor);
  });
  const empty = document.createElement("p");
  empty.className = "llm-empty";
  empty.hidden = true;
  empty.textContent = english ? "No matching models." : "没有匹配的模型。";
  catalog.append(empty);
  const chosen = { region: "all", category: "all" };

  // On phones, offer the same filters as compact native pickers.
  const pickers = new Map();
  for (const group of toolbar.querySelectorAll(".llm-filter")) {
    const select = document.createElement("select");
    const key = Object.keys(group.firstElementChild.dataset)[0];
    const name = group.getAttribute("aria-label");
    select.setAttribute("aria-label", name);
    for (const button of group.children) {
      const value = button.dataset[key];
      const label = value === "all" ? (english ? `All · ${name}` : `全部${name}`) : button.textContent;
      select.add(new Option(label, value));
    }
    select.addEventListener("change", () => {
      chosen[key] = select.value;
      apply();
    });
    group.after(select);
    pickers.set(key, select);
  }

  // Filtering hides rows in place; without JavaScript every provider stays listed.
  function apply() {
    const query = search.value.trim().toLowerCase();
    let shown = 0;
    for (const [index, vendor] of vendors.entries()) {
      const inRegion = chosen.region === "all" || vendor.dataset.region === chosen.region;
      let visible = 0;
      for (const group of vendor.querySelectorAll(".llm-group")) {
        const inCategory = chosen.category === "all" || group.dataset.category === chosen.category;
        let rows = 0;
        for (const model of group.querySelectorAll(".llm-model")) {
          const match = inRegion && inCategory && (!query || model.dataset.search.includes(query));
          model.hidden = !match;
          if (match) rows += 1;
        }
        group.hidden = rows === 0;
        visible += rows;
      }
      const option = jump.options[index + 1];
      option.disabled = option.hidden = vendor.hidden = visible === 0;
      shown += visible;
    }
    empty.hidden = shown > 0;
    jump.disabled = !shown;
    for (const [key, picker] of pickers) picker.value = chosen[key];
    for (const button of filters) {
      const [key, value] = Object.entries(button.dataset)[0];
      button.setAttribute("aria-pressed", String(chosen[key] === value));
    }
  }

  for (const button of filters) {
    button.addEventListener("click", () => {
      const [key, value] = Object.entries(button.dataset)[0];
      chosen[key] = value;
      apply();
    });
  }
  search.addEventListener("input", apply);
  toolbar.hidden = !vendors.length;

  // An opened row becomes the address, so a model can be linked directly.
  catalog.addEventListener("toggle", (event) => {
    const row = event.target;
    if (!row.matches?.(".llm-model")) return;
    if (row.open) history.replaceState(null, "", `#${encodeURIComponent(row.id)}`);
    else if (decodeURIComponent(location.hash.slice(1)) === row.id) history.replaceState(null, "", location.pathname + location.search);
  }, true);

  function reveal() {
    const id = decodeURIComponent(location.hash.slice(1));
    const row = id ? document.getElementById(id) : null;
    if (!row?.matches(".llm-model")) return;
    if (row.hidden) {
      Object.assign(chosen, { region: "all", category: "all" });
      search.value = "";
      apply();
    }
    row.open = true;
    row.scrollIntoView({ block: "start" });
  }
  window.addEventListener("hashchange", reveal);
  reveal();
})();
