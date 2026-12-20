// the toolbar runs in its own process: every command goes through the overlay's `fwd` to the main app
const invoke = (cmd, args) => window.__TAURI__.core.invoke("fwd", { name: cmd, args: args || {} });
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const MAC = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
const MOD = MAC ? "Ctrl+Option+Shift" : "Ctrl+Alt+Shift";

let info = { name: "", os: "windows", screens: [], current_screen: null, opts: {} };
let opts = {};
let stack = [];      // menu views; the last one is showing
let gaming = false;

const ico = (id, cls) => { const s = document.createElementNS("http://www.w3.org/2000/svg", "svg"); s.innerHTML = `<use href="#${id}"/>`; if (cls) s.setAttribute("class", cls); s.setAttribute("aria-hidden", "true"); return s; };
function el(tag, cls, ...kids) { const e = document.createElement(tag); if (cls) e.className = cls; e.append(...kids.filter(k => k != null)); return e; }
const call = (cmd, args) => invoke(cmd, args).catch((e) => console.error(cmd, e));

// ---- window size: tell the backend how big the content is whenever it changes ----
function fit() {
  requestAnimationFrame(() => {
    const r = $("wrap").getBoundingClientRect();
    call("toolbar_resize", { w: Math.ceil(r.width) + 4, h: Math.ceil(r.height) + 4 });
  });
}

// ---- menu model ----
const reconnect = (patch) => { Object.assign(opts, patch); call("toolbar_reconnect", patch); closeMenu(); };
const choice = (title, key, options) => ({
  title, items: options.map(([label, value]) => ({ label, check: opts[key] === value || (value == null && opts[key] == null), run: () => reconnect({ [key]: value }) })),
});
const macHost = () => info.os === "mac";
const act = (name, label) => ({ label, run: () => { call("toolbar_action", { name }); closeMenu(); } });
const confirmAct = (name, label) => ({ label, run: () => push({ confirm: t("confirmAct", label, info.name), yes: label, run: () => { call("toolbar_action", { name }); closeMenu(); } }) });

const views = {
  root: () => ({ items: [
    { label: t("tbDesktop"), go: views.desktop },
    { label: t("tbKeyboard"), go: views.keyboard },
    "sep",
    { label: t("tbSendTo", info.name || t("tbHost")), run: async () => { await call("toolbar_send", { folder: false }); closeMenu(); } },
    { label: t("tbSendFolder"), run: async () => { await call("toolbar_send", { folder: true }); closeMenu(); } },
    "sep",
    { label: t("tbStats"), hint: `${MOD}+S`, run: () => { call("toolbar_combo", { key: "s" }); closeMenu(); } },
    "sep",
    { label: t("tbEnd"), hint: `${MOD}+Q`, run: () => { call("toolbar_end"); closeMenu(); } },
  ] }),
  desktop: () => ({ title: t("tbDesktop"), items: [
    ...(info.shared ? [] : info.screens || []).slice(0, 12).map((s, i) => ({ label: t("screenN", i + 1) + (s.w ? `  (${s.w}×${s.h})` : ""), check: s.id === info.current_screen,
      run: () => { switchScreen(s.id); closeMenu(); } })),
    "sep", { note: t("tbNote") },
    { label: t("quality"), go: () => choice(t("quality"), "quality", [[t("tbSmoother"), "smoother"], [t("auto"), "auto"], [t("tbSharper"), "sharper"]]) },
    { label: t("resolution"), go: () => choice(t("resolution"), "size", [[t("tbMatch"), null], ["1280×720", "1280x720"], ["1920×1080", "1920x1080"], ["2560×1440", "2560x1440"], ["3840×2160", "3840x2160"]]) },
    { label: t("frameRate"), go: () => choice(t("frameRate"), "fps", [[t("tbMatch"), null], ["30 fps", 30], ["60 fps", 60], ["120 fps", 120], ["144 fps", 144]]) },
    { label: t("window"), go: () => choice(t("window"), "display_mode", [[t("tbBorderless"), "borderless"], [t("tbWindowed"), "windowed"], [t("tbFullscreen"), "fullscreen"]]) },
    { label: "HDR", check: !!opts.hdr, run: () => reconnect({ hdr: !opts.hdr }) },
    { label: t("reverseScroll"), check: !!opts.reverse_scroll, run: () => reconnect({ reverse_scroll: !opts.reverse_scroll }) },
  ] }),
  keyboard: () => ({ title: t("tbKeyboard"), items: [
    ...(info.shared ? [{ note: t("tbShared") }] : [
    act("lock", t("tbLock")), confirmAct("signout", t("tbSignOut")), confirmAct("restart", t("restart")), confirmAct("shutdown", t("shutdown")),
    "sep",
    act("explorer", macHost() ? t("tbFinder") : t("tbExplorer")),
    act("taskmgr", macHost() ? t("tbActMon") : t("tbTaskMgr")),
    act("control", macHost() ? t("tbSysSettings") : t("tbControl"))]),
  ] }),
};

// ---- menu rendering ----
function push(v) { stack.push(typeof v === "function" ? v() : v); render(); }
function pop() { stack.pop(); stack.length ? render() : closeMenu(); }
const MENU_ONLY = !!window.__SOLINEAR_MENU;  // opened from the in-stream toolbar's MORE: no pill, gone with the menu
function closeMenu() { if (MENU_ONLY) return call("toolbar_quit"); stack = []; $("panel").hidden = true; $("menuBtn").setAttribute("aria-expanded", "false"); fit(); $("menuBtn").focus(); }
function openMenu() { $("tip").hidden = true; stack = [views.root()]; $("menuBtn").setAttribute("aria-expanded", "true"); render(); }

function render() {
  const v = stack[stack.length - 1], p = $("panel");
  p.hidden = false; p.replaceChildren();
  if (v.confirm) {
    p.append(el("div", "ask", v.confirm));
    const no = el("button", "", t("cancel")), yes = el("button", "danger", v.yes);
    no.onclick = pop; yes.onclick = v.run;
    p.append(el("div", "btns", no, yes));
    no.focus();
    return fit();
  }
  if (v.title) {
    const b = el("button", "it back", ico("back"), el("span", "lab", v.title));
    b.setAttribute("role", "menuitem"); b.onclick = pop; p.append(b);
    p.append(el("div", "sep"));
  }
  for (const it of v.items) {
    if (it === "sep") { p.append(el("div", "sep")); continue; }
    if (it.note) { p.append(el("div", "note", it.note)); continue; }
    const b = el("button", "it", el("span", "lab", it.label), it.hint ? el("span", "hint", it.hint) : null,
      it.check ? ico("check", "ck") : null, it.go ? ico("chev", "ck") : null);
    b.setAttribute("role", it.check != null ? "menuitemradio" : "menuitem");
    if (it.check != null) b.setAttribute("aria-checked", String(!!it.check));
    b.onclick = it.go ? () => push(it.go) : it.run;
    p.append(b);
  }
  p.querySelector(".it:not(.back)")?.focus();
  fit();
}

$("panel").addEventListener("keydown", (e) => {
  const items = [...$("panel").querySelectorAll("button")], i = items.indexOf(document.activeElement);
  if (e.key === "ArrowDown") { items[(i + 1) % items.length]?.focus(); e.preventDefault(); }
  else if (e.key === "ArrowUp") { items[(i - 1 + items.length) % items.length]?.focus(); e.preventDefault(); }
  else if (e.key === "Escape" || e.key === "ArrowLeft") { pop(); e.preventDefault(); }
});
$("menuBtn").onclick = () => ($("panel").hidden ? openMenu() : closeMenu());

// ---- pill ----
// hover hints under the pill (a native tooltip doesn't show while the stream has focus)
const tips = {
  fullBtn: () => t("tbTipFull", `${MOD}+X`),
  gameBtn: () => gaming
    ? t("tbTipGameOn", `${MOD}+M`)
    : t("tbTipGameOff", `${MOD}+M`),
  menuBtn: () => t("tbTipMenu"),
};
let tipFor = null;
function showTip(id) {
  tipFor = id;
  if (!id || !$("panel").hidden) { $("tip").hidden = true; return fit(); }
  $("tip").innerHTML = tips[id](); $("tip").hidden = false; fit();
}
for (const id of Object.keys(tips)) {
  $(id).addEventListener("mouseenter", () => showTip(id));
  $(id).addEventListener("mouseleave", () => showTip(null));
}
$("fullBtn").ariaLabel = t("tbFullAria");
$("fullBtn").onclick = () => call("toolbar_combo", { key: "x" });
const setGaming = (on) => {
  gaming = on; $("gameBtn").setAttribute("aria-pressed", String(on));
  $("gameBtn").ariaLabel = t(on ? "tbGameOn" : "tbGameOff", `${MOD}+M`);
  // while the mouse is captured you can't hover for the hint: say how to get out, right under the bar
  $("gameNote").innerHTML = t("tbGameExit", `${MOD}+M`);
  $("gameNote").hidden = !on;
  fit();
  if (tipFor === "gameBtn") showTip("gameBtn");
};
setGaming(false);
// a refused toggle (the experimental client, a stream that isn't answering) flips the button back
// (each refusal undoes one flip, so two quick refused clicks end where they started)
$("gameBtn").onclick = () => { setGaming(!gaming); invoke("toolbar_combo", { key: "m" }).catch((e) => { console.error("toolbar_combo", e); setGaming(!gaming); }); };
listen("gaming-mode", (e) => setGaming(!!e.payload));

// Screen 1 | 2 on the pill (only when the host has more than one)
async function switchScreen(id) {
  const was = info.current_screen;
  info.current_screen = id; paintScreens();
  const r = await call("toolbar_switch_screen", { id });   // undefined if it failed
  info.current_screen = r ? r.current_screen : was;          // light the screen that's really showing
  paintScreens();
}
function paintScreens() {
  const box = $("screens"), list = (info.screens || []).slice(0, 12);
  box.hidden = list.length < 2;
  box.replaceChildren(...list.map((s, i) => {
    const b = el("button", "", String(i + 1));
    b.title = t("screenN", i + 1) + (s.w ? ` (${s.w}×${s.h})` : "") + (i < 12 ? ` · ${MOD}+F${i + 1}` : "");
    b.setAttribute("aria-pressed", String(s.id === info.current_screen));
    b.onclick = () => switchScreen(s.id);
    return b;
  }));
  fit();
}

// remember where the pill was dropped
$("grip").addEventListener("pointerup", () => call("toolbar_drag_end", { x: window.screenX, y: window.screenY }));
$("pill").addEventListener("pointerup", (e) => { if (e.target === $("pill")) call("toolbar_drag_end", { x: window.screenX, y: window.screenY }); });

(async () => {
  try { info = await invoke("toolbar_info"); } catch (e) { console.error(e); }
  opts = { ...(info.opts || {}) };
  paintScreens();
  if (MENU_ONLY) { $("pill").hidden = true; openMenu(); }
})();

// the MORE menu closes when you click away: on focus loss, or (if Windows kept focus on the stream) once the
// pointer has been over the menu and leaves it
if (MENU_ONLY) {
  addEventListener("blur", () => call("toolbar_quit"));
  let entered = false;
  document.addEventListener("pointerover", () => { entered = true; });
  document.documentElement.addEventListener("pointerleave", () => { if (entered && !document.hasFocus()) call("toolbar_quit"); });
}
