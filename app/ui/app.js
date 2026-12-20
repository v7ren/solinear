const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

// tiny DOM builder: h("div.cls", {attr}, ...children). Text goes in as text nodes, never HTML.
function h(tag, attrs, ...kids) {
  const [t, ...cls] = tag.split(".");
  const el = document.createElement(t);
  if (cls.length) el.className = cls.join(" ");
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (v === true) el.setAttribute(k, "");
    else if (v !== false && v != null) el.setAttribute(k, v);
  }
  for (const c of kids.flat()) if (c != null && c !== false) el.append(c);
  return el;
}
const icon = (id) => { const s = document.createElementNS("http://www.w3.org/2000/svg", "svg"); s.innerHTML = `<use href="#${id}"/>`; s.setAttribute("aria-hidden", "true"); return s; };
const pad2 = (n) => String(n).padStart(2, "0");

// confirmations hide by themselves; errors stay until dismissed
function toast(msg, error) {
  msg = String(msg);
  if (error && [...$("toasts").children].some((x) => x.dataset.msg === msg)) return;  // a 15 s poll mustn't stack them
  if (error) for (const old of [...document.querySelectorAll(".toast[role=alert]")].slice(0, -2)) old.remove();  // 3 at most
  const el = h("div.toast", { "data-msg": msg, role: error ? "alert" : null }, h("span.led." + (error ? "red" : "on")), h("span.grow", {}, msg),
    error && h("button", { "aria-label": t("dismiss"), onclick: () => el.remove() }, "✕"));
  $("toasts").append(el);
  if (!error) setTimeout(() => el.remove(), 4500);
}
const fail = (msg) => toast(msg, true);
function banner(msg) { $("bannerText").textContent = msg; $("banner").hidden = !msg; }
$("bannerX").onclick = () => banner("");

let S = null;                 // last state
const kindName = () => (S?.mac ? "Mac" : t("pc"));  // what to call this computer
let hostUi = new Map();       // ip -> {screen, busy, error}: survives re-renders
let hostSig = "";
let live = null;              // {ip, name, screen, stage} of the stream this device is playing, or null
let signing = false;          // waiting for the browser sign-in
let pollTimer = null;

// ---------- pages ----------
function go(page) {
  for (const b of document.querySelectorAll(".nav"))
    b.dataset.page === (page === "advanced" ? "settings" : page) ? b.setAttribute("aria-current", "page") : b.removeAttribute("aria-current");
  for (const s of document.querySelectorAll(".page")) s.hidden = s.id !== "page-" + page;
}
for (const b of document.querySelectorAll(".nav")) b.onclick = () => go(b.dataset.page);

// ---------- state ----------
let refreshing = false, refreshAgain = false;
async function refresh() {   // one at a time; a request meanwhile queues exactly one more
  if (refreshing) { refreshAgain = true; return; }
  refreshing = true;
  try { await refreshOnce(); } finally {
    refreshing = false;
    if (refreshAgain) { refreshAgain = false; refresh(); }
  }
}
async function refreshOnce() {
  try { S = await invoke("state"); } catch (e) { fail(t("errState", e)); return; }
  if (S.error) banner(S.error);
  const needs = S.missing && S.missing.length;
  const signedIn = S.signed_in && !needs;
  if (signedIn) signing = false;
  $("welcome").hidden = signedIn;
  $("app").hidden = !signedIn;
  if (!signedIn) {
    $("welcomeText").textContent = needs ? t("installFirst", S.missing.join(t("and")))
      : t("welcomeText");
    $("signinBtn").hidden = !!needs;
    $("signinBtn").disabled = signing;
    $("signinHint").hidden = !signing;
    return;
  }
  const acct = S.account || t("signedIn");
  $("acct").textContent = acct;
  $("acct").title = acct;
  $("avatar").textContent = acct.replace(/[^a-z0-9]/gi, "").slice(0, 2).toUpperCase() || "··";
  $("mod").textContent = S.mac ? "Ctrl+Option+Shift" : "Ctrl+Alt+Shift";
  renderThisPc();
  if (!document.hidden) loadHosts();   // state() still runs hidden: it is what retries starting the host
}

function renderThisPc() {
  const kind = kindName();
  $("navThis").textContent = t("thisKind", kind);
  $("thisTitle").textContent = t("thisKind", kind);
  $("hostTitle").textContent = t("letStream", kind);
  $("deviceName").textContent = S.device_name || "";
  const sw = $("hostSwitch");
  sw.setAttribute("aria-checked", String(hostBusy ?? !!S.is_host));
  const on = !!S.is_host;
  const perms = S.perms || {};
  // a Mac can only start hosting once both permissions are on (turning it off always works)
  const needPerms = S.mac && S.can_host && !on && (perms.screen === false || perms.input === false);
  sw.disabled = !S.can_host || needPerms || hostBusy != null;
  $("hostStatus").textContent = !S.can_host ? t("notAvailable") : hostStatus();
  $("hostLed").className = "led" + (on ? " red pulse" : "");
  $("navLed").className = "led" + (on ? " red pulse" : "");
  const note = $("hostNote");
  note.hidden = false;
  if (!S.can_host) note.textContent = S.mac
    ? t("noteMacSun")
    : t("noteNoPc");
  else if (needPerms) note.textContent = t("noteNeedPerms");
  else if (on && !S.mac) note.textContent = t("noteAdminOn");
  else if (!on && !S.mac) note.textContent = t("noteAdminOff");
  else note.hidden = true;
  // numbered steps with live ticks, shown only while something is still off (focus/15 s refresh re-ticks them)
  const tick = (ok) => (ok ? "✓" : "○");
  $("macPerms").hidden = !(S.mac && (!S.can_host || perms.screen === false || perms.input === false));
  $("permSun").textContent = "1 " + tick(S.can_host);
  $("copyBrew").hidden = !!S.can_host;
  for (const [k, txt, btn, n] of [["screen", "permScreen", "allowScreen", 2], ["input", "permInput", "allowInput", 3]]) {
    $(txt).textContent = `${n} ${tick(perms[k] !== false)}`;
    $(btn).hidden = perms[k] !== false;
  }
  // hosting with a permission missing: say so once per run (the stream would be black, or clicks/keys ignored)
  const missing = S.mac && on && (perms.screen === false ? t("screenRecording") : perms.input === false ? t("accessibility") : null);
  if (missing && !window.__permWarned) { window.__permWarned = true; fail(t("permWarn", missing)); }
  $("loginSwitch").setAttribute("aria-checked", String(!!S.start_at_login));
}

$("loginSwitch").onclick = async (e) => {
  const sw = e.currentTarget, want = sw.getAttribute("aria-checked") !== "true";
  sw.disabled = true; sw.setAttribute("aria-checked", String(want));
  try { S = await invoke("set_autostart", { enabled: want }); }
  catch (err) { banner(t("errLogin", err)); }
  sw.disabled = false;
  refresh();
};

let hostBusy = null;  // what set_hosting is switching to, while it runs (a refresh mid-way must not undo the switch)
const hostStatus = () => hostBusy != null ? (hostBusy ? t("settingUp") : t("turningOff")) : S.is_host ? t("ready") : t("off");
async function setHosting(want) {
  if (hostBusy != null) return;
  hostBusy = want; renderThisPc(); loadHosts();
  try { S = await invoke("set_hosting", { enabled: want }); }
  catch (err) { banner(String(err).startsWith("Allow ") ? String(err) : t("errHosting")); }
  hostBusy = null;
  refresh();
}
$("hostSwitch").onclick = () => setHosting(!S.is_host);

// ---------- sign in / switch ----------
// the system opens the link in the default browser's last profile, which may be the wrong one
const showLink = (r) => ($("signinUrl").value = (r && r.url) || "");
$("copyUrl").onclick = async () => {
  try { await navigator.clipboard.writeText($("signinUrl").value); $("copyUrl").textContent = t("copied"); }
  catch { $("signinUrl").select(); }
};
function waitForSignIn() {
  signing = true;
  refresh();
  clearInterval(pollTimer);
  pollTimer = setInterval(async () => { await refresh(); if (!signing) clearInterval(pollTimer); }, 1500);
}
$("signinBtn").onclick = async () => {
  $("signinBtn").disabled = true;
  try { showLink(await invoke("sign_in")); waitForSignIn(); }
  catch (e) { fail(t("errSignIn", e)); $("signinBtn").disabled = false; }
};
$("switchBtn").onclick = async () => {
  try { showLink(await invoke("switch_account")); hostSig = ""; waitForSignIn(); }
  catch (e) { fail(t("errSwitch", e)); }
};

// ---------- devices ----------
async function loadHosts(force) {
  let list;
  try { list = await invoke("hosts"); live = await invoke("session"); } catch (e) { return; }
  for (const [ip, r] of restarts) {
    const up = list.some(x => x.ip === ip && x.online);
    if (!up) r.down = true;
    else if (r.down || Date.now() - r.at > 300000) restarts.delete(ip);  // answers again (or gave up waiting)
  }
  // first run: nothing else to connect to yet, and the card hasn't been closed
  const intro = !list.some((x) => !x.this_device) && !localStorage.getItem("introDone");
  const sig = JSON.stringify([list, live, [...restarts.keys()], latestBuild(), intro, intro && [S?.is_host, S?.can_host, S?.perms, hostBusy]]);
  if (sig === hostSig && !force) return;   // don't rebuild (and steal focus) when nothing changed
  hostSig = sig;
  $("navCount").textContent = pad2(list.length);
  paintAiHosts(list);
  const box = $("hosts");
  box.replaceChildren();
  if (intro) box.append(introCard());
  else if (!list.length) box.append(h("div.card.empty", {}, h("div.os", {}, icon("i-off")),
    h("div.dot", {}, t("noDevices")),
    h("p", {}, t("noDevicesDesc")),
    h("button.btn", { onclick: () => { localStorage.removeItem("introDone"); loadHosts(true); } }, t("showSetup"))));
  for (const host of list.filter(x => !x.shared)) box.append(hostCard(host));
  const shared = list.filter(x => x.shared);
  if (shared.length) box.append(h("h2.shared-h", {}, t("sharedWithYouCaps"), h("span.small.muted", {}, t("sharedWithYouSub"))));
  for (const host of shared) box.append(hostCard(host));
}
const ANDROID_APK = "https://github.com/v7ren/solinear/releases/tag/android-build";
function introCard() {
  const kind = kindName();
  // can't be switched on from here (a Mac missing permissions or Sunshine): the page that explains why
  const blocked = !S?.can_host || (S.mac && !S.is_host && (S.perms?.screen === false || S.perms?.input === false));
  const url = h("input.mono", { readonly: true, value: ANDROID_APK, "aria-label": t("androidLink") });
  const copy = h("button.btn-line.mono", {}, t("copyLink"));
  copy.onclick = async () => { try { await navigator.clipboard.writeText(ANDROID_APK); copy.textContent = t("copied"); } catch { url.select(); } };
  return h("div.card.intro", {},
    h("div", {}, h("h2", {}, t("reachThis", kind)),
      h("p.muted.small", {}, t("onlyYours")),
      blocked ? h("button.btn-line", { onclick: () => go("thispc") }, t("openThis", kind))
        : h("div.row", {}, h("span.mono.small", { "aria-live": "polite" }, hostStatus()),
            h("button.switch.lg", { role: "switch", "aria-checked": String(hostBusy ?? !!S.is_host), "aria-label": t("letStream", kind), disabled: hostBusy != null, onclick: () => setHosting(!S.is_host) }))),
    h("div", {}, h("h2", {}, t("reachOther")),
      h("ol.small.muted", {},
        h("li", {}, t("intro1")),
        h("li", {}, t("intro2")),
        h("li", {}, t("intro3"))),
      h("p.muted.small", {}, t("introAndroid")),
      h("div.linkrow", {}, url, copy)),
    h("button.link.small", { onclick: () => { localStorage.setItem("introDone", "1"); loadHosts(true); } }, t("close")));
}
$("scanBtn").onclick = async (e) => {
  const b = e.currentTarget; b.disabled = true;
  await loadHosts(true);
  b.disabled = false;
};

// ip -> {down}: hosts we restarted, shown as "Restarting…" until they have gone down and answer again
const restarts = new Map();
const behind = (host) => latestBuild() > 0 && !host.this_device && (host.build || 0) < latestBuild();  // runs an older Solinear
const hostMenu = (host) => {
  const items = [...(host.agents?.length ? [["doit", t("doItForMe")]] : []), ["restart", t("restart")], ["shutdown", t("shutdown")], ...(host.sleep === 1 ? [["sleep", t("sleep")]] : []),
    ...(host.update === 1 && behind(host) ? [["update", t("update")]] : [])];
  const pop = h("div.menu", { hidden: true }, items.map(([act, label]) =>
    Object.assign(h("button", { role: "menuitem" }, label), { onclick: () => { pop.hidden = true; act === "doit" ? doItDlg(host) : confirmAct(host, act, label); } })),
    host.this_device && Object.assign(h("button", { role: "menuitem" }, t("copyDiag")), { onclick: () => { pop.hidden = true; copyDiag(); } }));  // this app's report, so only on this PC's own row
  const b = h("button.kebab", { "aria-label": t("actionsAria", host.name), "aria-haspopup": "menu", title: t("menuTitle") }, "⋮");
  b.onclick = (e) => { e.stopPropagation(); const open = pop.hidden; closeMenus(); pop.hidden = !open; };
  return h("div.kebab-wrap", {}, b, pop);
};
// Dialogs: focus in on open, back to the opener on close, Escape = the Cancel/Deny button, Tab stays inside.
function openDlg(back) {
  const opener = document.activeElement, rm = back.remove.bind(back);
  back.remove = () => { rm(); if (opener?.isConnected) opener.focus(); };
  document.body.append(back);
  back.querySelector("input,button,[tabindex]")?.focus();
  return back;
}
addEventListener("keydown", (e) => {
  const m = [...document.querySelectorAll(".modal")].pop();
  if (!m) return;
  if (e.key === "Escape") { e.preventDefault(); (m.querySelector(".row .btn-line") || { click: () => m.remove() }).click(); }
  else if (e.key === "Tab") {
    const f = [...m.querySelectorAll("input,button,[tabindex]")].filter((x) => !x.disabled);
    if (!f.length) return;
    const first = f[0], last = f[f.length - 1];
    if (!m.contains(document.activeElement)) { e.preventDefault(); first.focus(); }
    else if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
    else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
  }
});
// "Do it for me": a task in plain words for an AI agent on that PC (Agent mode there); progress and its questions come back here.
function doItDlg(host) {
  let id = null, since = 0, running = false, closed = false, last = null;
  const tools = new Map();
  const call = (op, body) => invoke("agent_call", { ip: host.ip, op, body }).catch((e) => { throw String(e).replace(/^\d+:/, ""); });
  const pick = h("select", { "aria-label": t("agentAria") }, host.agents.map((a) => h("option", { value: a.id }, a.label)));
  const task = h("textarea", { rows: 4, placeholder: t("taskPlaceholder"), "aria-label": t("taskAria"), style: "resize:vertical" });
  const log = h("div", { "aria-live": "polite", style: "max-height:260px;overflow:auto;margin-top:8px;font-size:13px" });
  const note = h("p.muted.tiny", {}, "");
  const go = h("button.btn", {}, t("start")), stop = h("button.btn.stop", { hidden: true }, t("stop")), x = h("button.btn-line", {}, t("close"));
  const add = (t, cls = "") => { last = null; const d = h("div" + cls, { style: "margin:6px 0" }, t); log.append(d); log.scrollTop = log.scrollHeight; return d; };
  const busy = (on) => { running = on; if (!on) for (const c of log.querySelectorAll(".apr")) c.parentNode.remove(); go.hidden = on; stop.hidden = !on; task.disabled = pick.disabled = on; };
  const close = () => { closed = true; if (running && id) call("cancel", { id }).catch(() => {}); back.remove(); };
  const ask = (e) => {
    const done = async (allow, card) => {
      yes.disabled = no.disabled = true;
      try { await call("permission", { id, request_id: e.request_id, allow }); card.querySelector(".apr")?.remove(); card.append(allow ? t("allowedDot") : t("deniedDot")); }
      catch (er) { yes.disabled = no.disabled = false; fail(t("errAnswer", er)); }
    };
    const yes = h("button.btn", {}, t("approve")), no = h("button.btn-line", {}, t("deny"));
    const card = h("div.err", { role: "alert" }, h("b", {}, t("itAsks")), e.title || t("toContinue"), h("div.apr", { style: "display:flex;gap:8px;margin-top:6px" }, yes, no));
    yes.onclick = () => done(true, card); no.onclick = () => done(false, card);
    log.append(card); log.scrollTop = log.scrollHeight; yes.focus();
  };
  const event = (e) => {
    since = e.seq;
    if (e.kind === "text") { if (!last) last = add(""); last.append(e.text); }
    else if (e.kind === "tool") {
      let d = tools.get(e.id);
      if (!d) { d = add("", ".muted"); d.title = ""; tools.set(e.id, d); }
      d.title = e.title || d.title;
      d.textContent = (e.status === "completed" ? "✓ " : e.status === "failed" ? "✗ " : "▸ ") + d.title;
    } else if (e.kind === "permission") { last = null; ask(e); }
    else if (e.kind === "done") { busy(false); note.textContent = e.stop_reason === "cancelled" ? t("stoppedDot") : t("doneDot"); go.textContent = t("send"); task.value = ""; task.placeholder = t("followUp"); }
    else if (e.kind === "error") { busy(false); note.textContent = t("errorMsg", e.message); }
  };
  const poll = async () => {
    let fails = 0;
    while (!closed && running) {
      try {
        const evs = await call("events", { id, since, wait_s: 25 });
        fails = 0;
        for (const e of evs) if (e.seq > since) event(e);
        if (!evs.length) await new Promise((r) => setTimeout(r, 1500));
      } catch (er) {
        if (++fails > 3) { busy(false); note.textContent = t("lostConn", er); return; }
        await new Promise((r) => setTimeout(r, 2000));
      }
    }
  };
  go.onclick = async () => {
    const text = task.value.trim();
    if (!text) return;
    go.disabled = true;
    try {
      if (id) await call("reply", { id, prompt: text }); else id = (await call("start", { agent: pick.value, prompt: text })).id;
      if (closed) { call("cancel", { id }).catch(() => {}); return; }
      add(text, ".muted"); note.textContent = t("working"); busy(true); poll();
    } catch (er) { note.textContent = String(er); }
    go.disabled = false;
  };
  stop.onclick = () => call("cancel", { id }).catch((er) => fail(t("errStop", er)));
  x.onclick = close;
  const back = h("div.modal", {}, h("div.dlg", { role: "dialog", "aria-label": t("doItAria", host.name), style: "width:460px;max-width:92vw" },
    h("p", {}, h("b", {}, t("doItTitle", host.name))),
    host.agents.length > 1 ? pick : h("p.muted.tiny", {}, host.agents[0].label), task, log, note,
    h("div.row", {}, x, stop, go)));
  openDlg(back);
  task.focus();
}
function confirmDlg(text, sub, yesLabel, onYes) {
  const close = () => back.remove();
  const back = h("div.modal", {}, h("div.dlg", { role: "alertdialog", "aria-label": text },
    h("p", {}, text), h("p.muted.tiny", {}, sub),
    h("div.row", {}, Object.assign(h("button.btn-line", {}, t("cancel")), { onclick: close }), Object.assign(h("button.btn", {}, yesLabel), { onclick: () => { close(); onYes(); } }))));
  openDlg(back);
}
const closeMenus = () => { for (const m of document.querySelectorAll(".menu")) m.hidden = true; };
addEventListener("click", closeMenus);
function confirmAct(host, act, label) {
  const close = () => back.remove();
  const yes = h("button.btn", {}, label.toUpperCase());
  const back = h("div.modal", {}, h("div.dlg", { role: "alertdialog", "aria-label": `${label} ${host.name}` },
    h("p", {}, t("confirmAct", label, host.name)),
    h("p.muted.tiny", {}, act === "update" ? t("installsBuild", latestBuild()) : act === "restart" ? t("warnRestart") : act === "shutdown" ? t("warnShutdown") : t("warnSleep")),
    h("div.row", {}, Object.assign(h("button.btn-line", {}, t("cancel")), { onclick: close }), yes)));
  yes.onclick = async () => {
    close();
    try {
      await invoke("host_action", { ip: host.ip, name: act });
      if (act === "restart" || act === "update") restarts.set(host.ip, { down: false, at: Date.now() });
      toast(act === "restart" ? t("toastRestarting", host.name) : act === "update" ? t("toastUpdating", host.name) : t("toastSent", label, host.name));
      loadHosts(true);
    } catch (e) { fail(t("errAct", label.toLowerCase(), host.name, e)); }
  };
  back.onclick = (e) => e.target === back && close();
  openDlg(back);
  yes.focus();
}

let runSeq = Date.now();  // connect attempts: only ever goes up, also across a reload
function hostCard(host) {
  const ui = hostUi.get(host.ip) || {};
  hostUi.set(host.ip, ui);
  const screens = host.screens || [];
  if (!ui.screen || !screens.some(s => s.id === ui.screen)) ui.screen = (screens.find(s => s.primary) || screens[0] || {}).id ?? null;
  const streaming = live && live.ip === host.ip;
  if (streaming && live.screen && screens[live.screen - 1]) ui.screen = screens[live.screen - 1].id;  // show what's on screen

  const restarting = restarts.has(host.ip);
  const badge = restarting ? t("restartingEll") : host.online ? (host.path || `${host.direct ? t("direct") : t("relayed")}${host.ms != null ? ` · ${host.ms} ms` : ""}`) : host.state_text || (host.wakeable ? t("asleep") : t("offline"));
  const pick = host.shared ? h("span.single", {}, t("sharedBy", host.owner || t("someone")))
    : screens.length > 1
    ? h("div.seg.sm", { role: "group", "aria-label": t("screenAria") }, screens.map((s, i) => {
        const b = h("button", { "aria-pressed": String(s.id === ui.screen), title: `${s.w}×${s.h}${s.primary ? " · " + t("main") : ""}` }, t("screenN", i + 1));
        b.onclick = () => { ui.screen = s.id; for (const x of b.parentNode.children) x.setAttribute("aria-pressed", String(x === b)); };
        return b;
      }))
    : null;
  const err = h("div.err", { role: "alert", hidden: !ui.error }, h("span.led.red"), h("span", {}, ui.error || ""), h("a", { href: "#", onclick: (e) => { e.preventDefault(); copyDiag(); } }, " " + t("copyDiag")));
  const stage = h("div.stage", { "aria-live": "polite", hidden: true }, h("span.spin"), h("span", {}, ""));
  // send files: buttons, or drop files/folders on the card (see the drag-drop listener below)
  const xfer = h("div.stage", { "aria-live": "polite", hidden: true }, h("span.spin"), h("span", {}, ""));
  const send = (folder) => invoke("pick_and_send", { ip: host.ip, name: host.name, folder }).catch((e) => fail(t("errSend", e)));
  const sendRow = host.online && host.share
    ? h("div.files", {},
        h("span.mono.tiny", {}, t("filesCaps")),
        Object.assign(h("button.btn-line", { title: t("pickFiles", host.name) }, t("sendFiles")), { onclick: () => send(false) }),
        Object.assign(h("button.btn-line", { title: t("pickFolder", host.name) }, t("sendFolder")), { onclick: () => send(true) }),
        h("span.muted.tiny.hint", {}, t("orDrop")))
    : null;
  ui.transfer = (done, total) => {
    xfer.hidden = !total;
    xfer.lastChild.textContent = total ? t("sendingPct", Math.floor((done / total) * 100), mb(total)) : "";
  };
  ui.repaint = () => paint();
  const btn = h("button", {});
  const menu = host.online && !restarting && !host.shared ? hostMenu(host) : null;  // a PC shared with you has no power menu
  const wake = !host.online && host.wakeable;  // asleep, and a Solinear Waker is home to wake it
  const paint = () => {
    // no CANCEL mid-pair (a retry would pair on top of it), nor while another stream is up (cancel disconnects)
    const stuck = ui.busy === "play" && (!!live || ui.stage === "Pairing with the PC");
    btn.disabled = !streaming && (ui.busy ? stuck : (!host.online && !wake) || restarting);
    // the round red Play when it can just connect; words for every other state. "go": what a joined code presses
    const round = !streaming && !ui.busy && !wake;
    btn.className = "go " + (round ? "play" : streaming ? "btn stop" : "btn-line");
    round ? btn.setAttribute("aria-label", t("connectTo", host.name)) : btn.removeAttribute("aria-label");
    btn.title = round ? t("btnConnect") : "";
    btn.replaceChildren(...(streaming ? [t("btnDisconnect")] : ui.busy ? [h("span.spin"), stuck ? t("btnConnecting") : t("btnCancel")]
      : wake ? [t("btnWake")] : [icon("i-play")]));
    const step = streaming ? live.stage : ui.busy ? ui.stage : null;  // what the connection is doing right now
    stage.hidden = !step; stage.lastChild.textContent = step ? step + "…" : "";
    err.hidden = !ui.error; err.children[1].textContent = ui.error || "";
  };
  btn.onclick = async () => {
    if (streaming) {
      btn.disabled = true;
      try { await invoke("disconnect"); } catch (e) { fail(t("errDisconnect", e)); }
      return loadHosts(true);
    }
    // busy state lives on ui and repaints go through ui.repaint: the card may be rebuilt while we wait
    if (ui.busy) {  // CANCEL
      const playing = ui.busy === "play", cancelled = ui.run;
      ui.run = 0; ui.busy = ui.stage = null; ui.repaint();
      if (playing) invoke("disconnect", { run: cancelled }).catch((e) => fail(t("errCancel", e)));  // a wake just stops being waited for
      return;
    }
    const run = (ui.run = ++runSeq);
    ui.busy = wake ? "wake" : "play"; ui.error = null;
    ui.stage = wake ? t("waking") : null;
    ui.repaint();
    let error = null;
    if (wake) {
      try { await invoke("wake", { ip: host.ip }); } catch (e) { error = String(e); }
    } else {
      try {
        const r = await invoke("play", { ip: host.ip, name: host.name, screen: screens.length > 1 ? ui.screen : null, run });
        if (!r.ok && !r.cancelled) error = r.error || t("errStream");
      } catch (e) { error = t("errStreamRetry"); }
    }
    if (ui.run !== run) return;  // cancelled meanwhile
    ui.busy = ui.stage = null; ui.error = error; ui.repaint();
    if (wake && !error) loadHosts(true);
  };
  paint();
  // the PC's screen: its desktop wallpaper (own PCs only, the last copy kept), else plain glass; red while streaming
  const screen = h("div.screen" + (streaming ? ".on" : "") + (host.online ? "" : ".sleep"), { title: host.shared ? t("wpPrivate") : null },
    host.online && h("span.chip.ip", {}, host.ip),
    streaming && h("span.tag.live", {}, live.stage ? t("btnConnecting") : t("tagStreaming")),
    h("span.chip.lbl", {}, icon(host.os === "mac" ? "i-mac" : "i-win"), host.name));
  wallpaper(host, screen);
  const pickRow = host.shared || screens.length > 1 ? h("div.bottom", {}, pick) : null;
  return h("div.card.host" + (host.online ? "" : ".off"), { "data-ip": host.share && host.online ? host.ip : null, "data-host": host.ip, "data-name": host.name },
    screen,
    h("div.top", {},
      h("div.grow", {},
        h("div.nm", {}, h("b", { title: host.name }, host.name),
          host.shared && h("span.tag", { title: t("tagSharedTitle", host.owner || t("itsOwner")) }, t("tagShared")),
          host.this_device && h("span.tag", { title: t("tagThisTitle") }, t("tagThis"))),
        h("div.badges", {}, h("span.badge" + (host.online && !restarting ? ".g" : ""), { title: badge }, badge),
          !restarting && host.online && behind(host) && h("span.badge.behind", { title: t("olderBuild", latestBuild()) }, host.build ? t("buildN", host.build) : t("oldBuild")))),
      menu, btn),
    pickRow,
    stage,
    sendRow,
    xfer,
    err);
}
// ip -> {id, url}: each own PC's wallpaper as last shown, so a repaint doesn't ask again
const walls = new Map();
function wallpaper(host, screen) {
  if (!host.wallpaper || host.shared) return;   // a friend's PC never shows one
  const show = (url) => { screen.classList.add("wp"); screen.style.backgroundImage = `url("${url}")`; };
  const have = walls.get(host.ip);
  if (have?.id === host.wallpaper) return show(have.url);
  invoke("wallpaper", { ip: host.ip }).then((w) => { if (w?.url) { walls.set(host.ip, w); show(w.url); } }).catch(() => {});
}
const mb = (n) => n >= 1 << 30 ? (n / (1 << 30)).toFixed(1) + " GB" : n >= 1 << 20 ? (n / (1 << 20)).toFixed(1) + " MB" : Math.max(1, Math.round(n / 1024)) + " KB";

// files dropped on a device card go to that device (where the OS lets them in: an app running as administrator
// on Windows gets no drops from normal windows, so there it's the buttons)
try {
  window.__TAURI__.webview.getCurrentWebview().onDragDropEvent((e) => {
    const p = e.payload;
    const at = (pos) => pos && document.elementFromPoint(pos.x / devicePixelRatio, pos.y / devicePixelRatio)?.closest(".card.host[data-ip]");
    for (const c of document.querySelectorAll(".card.drop")) c.classList.remove("drop");
    if (p.type === "over" || p.type === "enter") at(p.position)?.classList.add("drop");
    if (p.type === "drop") {
      const card = at(p.position);
      if (!card) return toast(t("dropHint"));
      invoke("send_files", { ip: card.dataset.ip, name: card.dataset.name, paths: p.paths }).catch((err) => fail(t("errSend", err)));
    }
  });
} catch (e) { /* the browser mock: no drops */ }
listen("transfer", (e) => hostUi.get(e.payload.ip)?.transfer?.(e.payload.done, e.payload.total));

// ---------- settings ----------
let settings = {};
const save = async () => {
  try { settings = await invoke("save_settings", settings); } catch (e) { fail(t("errSaveSettings", e)); }
};
function paintSettings() {
  for (const seg of document.querySelectorAll("#page-settings .seg"))
    for (const b of seg.children) b.setAttribute("aria-pressed", String(settings[seg.dataset.key] === b.dataset.v));
  for (const id of ["reverse_scroll", "match_keys", "ai_control", "ai_shell", "agent_mode", "privacy_blackout", "privacy_lock", "notify_connect", "beta_updates", "experimental_solclient"]) $(id).setAttribute("aria-checked", String(!!settings[id]));
  $("ai_shell").disabled = !settings.ai_control;
  $("agentsFound").textContent = (settings.agents || []).length ? t("foundHere", settings.agents.join(", ")) : t("noAgent");
  $("inbox").value = settings.inbox || "";
  $("open_links").setAttribute("aria-checked", String(!!settings.open_links));
}
$("open_links").onclick = async () => {
  try { settings = await invoke("set_open_links", { enabled: !settings.open_links }); paintSettings(); } catch (e) { toast(t("errSave", e)); }
};
$("beta_updates").onclick = async () => {
  try { settings = await invoke("set_beta_updates", { enabled: !settings.beta_updates }); } catch (e) { return toast(t("errSave", e)); }
  paintSettings();
  if (!settings.beta_updates) toast(t("betaOffNote"));
  checkUpdate();  // the strip offers or drops the beta build right away
};
$("experimental_solclient").onclick = async () => {
  try { settings = await invoke("set_experimental_client", { on: !settings.experimental_solclient }); } catch (e) { return toast(t("errSave", e)); }
  paintSettings();
};
$("copyBrew").onclick = async () => {
  try { await navigator.clipboard.writeText($("brewCmd").textContent); toast(t("cmdCopied")); } catch (e) { fail(t("errCopy", e)); }
};
$("allowScreen").onclick = () => invoke("allow", { kind: "screen" });
$("allowInput").onclick = () => invoke("allow", { kind: "input" });
$("inboxBtn").onclick = async () => {
  try { settings = await invoke("choose_inbox"); paintSettings(); } catch (e) { fail(t("errFolder", e)); }
};
for (const seg of document.querySelectorAll("#page-settings .seg"))
  for (const b of seg.children) b.onclick = () => { settings[seg.dataset.key] = b.dataset.v; paintSettings(); save(); };
// the language: the config is what the stream toolbar reads, localStorage what this window and the popup read at load
for (const b of $("langSeg").children) b.onclick = async () => {
  try { await invoke("set_language", { lang: b.dataset.v }); } catch (e) { return fail(t("errSave", e)); }
  localStorage.setItem("lang", b.dataset.v);
  sessionStorage.setItem("page", "settings");
  sessionStorage.setItem("tab", "general");
  location.reload();
};
// the theme: the config remembers it, localStorage is what the page reads before its first paint
const dark = matchMedia("(prefers-color-scheme: dark)");
function applyTheme(v) {
  v ? localStorage.setItem("theme", v) : localStorage.removeItem("theme");
  document.documentElement.dataset.theme = v || (dark.matches ? "dark" : "light");
}
dark.addEventListener("change", () => applyTheme(settings.theme || ""));   // "System" follows the OS while the window is open
for (const b of $("themeSeg").children) b.onclick = async () => {
  try { settings = await invoke("set_theme", { theme: b.dataset.v }); } catch (e) { return fail(t("errSave", e)); }
  applyTheme(settings.theme); paintSettings();
};
function tab(name) {
  for (const b of $("setTabs").children) b.setAttribute("aria-selected", String(b.dataset.tab === name));
  for (const p of document.querySelectorAll(".tabpane")) p.hidden = p.dataset.tab !== name;
}
for (const b of $("setTabs").children) b.onclick = () => tab(b.dataset.tab);
tab(sessionStorage.getItem("tab") || "general");
sessionStorage.removeItem("tab");
for (const id of ["reverse_scroll", "match_keys", "privacy_blackout", "privacy_lock", "notify_connect"]) $(id).onclick = () => { settings[id] = !settings[id]; paintSettings(); save(); };
for (const id of ["ai_control", "ai_shell"]) $(id).onclick = async () => {
  const want = { control: !!settings.ai_control, shell: !!settings.ai_shell };
  want[id === "ai_control" ? "control" : "shell"] = !settings[id];
  try { settings = await invoke("set_ai", want); paintSettings(); } catch (e) { fail(t("errSave", e)); }
};
// ---------- Connect an AI: add our MCP server to Claude Code, or copy the setup; which computers allow it ----------
function paintAiHosts(list) {
  const rows = list.filter((x) => !x.this_device && !x.shared);
  $("caList").replaceChildren(...(rows.length ? rows.map((x) => h("div", {}, x.name + ": " + t(!x.online ? "caOff" : x.ai_control ? "caYes" : "caNo"))) : [t("caNone")]));
}
let aiSetup = { claude: false, config: "" };
invoke("ai_setup").then((s) => {
  aiSetup = s;
  $("caAdd").disabled = !s.claude;
  $("caClaude").textContent = t(s.claude ? "caClaudeReady" : "caClaudeMissing");
}).catch(() => {});
$("caAdd").onclick = async () => {
  $("caAdd").disabled = true;
  try { $("caClaude").textContent = t((await invoke("ai_add_claude")).new ? "caAdded" : "caAlready"); }
  catch (e) { fail(t("caErr", e)); }
  $("caAdd").disabled = false;
};
$("caCopy").onclick = async () => {
  try { await navigator.clipboard.writeText(aiSetup.config); toast(t("caCopied")); } catch (e) { fail(t("errCopy", e)); }
};
// ---------- "Ask my phone first": the switch, the phone, and the questions that wait (host's own window only) ----------
let appr = { ask: false, approver: null, enrol: null, pending: [] };
function paintApprover() {
  $("approve_ask").setAttribute("aria-checked", String(!!appr.ask));
  $("approverRow").hidden = !appr.approver;
  if (appr.approver) $("approverName").textContent = t("approverLine", appr.approver.device, appr.approver.fingerprint);
}
$("approve_ask").onclick = async () => {
  try { appr = await invoke("approve_set", { ask: !appr.ask }); paintApprover(); } catch (e) { fail(t("errSave", e)); }
};
$("approverRemove").onclick = () => {
  confirmDlg(t("stopUsingQ", appr.approver.device), t("stopUsingSub"), t("stopCaps"),
    () => invoke("approve_remove").then((a) => { appr = a; paintApprover(); }).catch((e) => fail(t("errRemove", e))));
};
let askDlg = null, askKey = "";
async function pollApprovals() {
  try { appr = await invoke("approve_state"); } catch (e) { return; }
  paintApprover();
  const e = appr.enrol, p = appr.pending[0];
  const key = e ? "e" + e.fingerprint : p ? "p" + p.id : "";
  if (key === askKey) return;
  askKey = key;
  askDlg?.remove(); askDlg = null;
  if (!key) return;
  const answer = (fn) => () => { fn().then((a) => { appr = a; paintApprover(); }).catch((x) => fail(String(x))); };
  const buttons = e
    ? [[t("dontAllow"), () => invoke("approve_enrol", { accept: false })], [t("useThisPhone"), () => invoke("approve_enrol", { accept: true })]]
    : [[t("deny"), () => invoke("approve_decide", { id: p.id, allow: false })], [t("allow"), () => invoke("approve_decide", { id: p.id, allow: true })]];
  const body = e
    ? [h("p", {}, t("useToApprove", e.device, appr.approver ? t("insteadOf", appr.approver.device) : "")),
       h("p.muted.tiny", {}, t("keyIs", e.fingerprint))]
    : [h("p", {}, p.kind === "command" ? t("agentWantsRun", p.from) : t("agentWantsUse", p.from)),
       p.kind === "command" ? h("pre.mono", { style: "white-space:pre-wrap;max-height:40vh;overflow:auto" }, p.summary) : "",
       h("p.muted.tiny", {}, t("noAnswerDeny"))];
  askDlg = h("div.modal", {}, h("div.dlg", { role: "alertdialog", "aria-label": t("aiApproval") }, ...body,
    h("div.row", {}, ...buttons.map(([t, f], i) => Object.assign(h(i ? "button.btn" : "button.btn-line", {}, t), { onclick: answer(f) })))));
  openDlg(askDlg);
}
setInterval(pollApprovals, 2000);
pollApprovals();
$("agent_mode").onclick = async () => {
  try { settings = await invoke("set_agent_mode", { enabled: !settings.agent_mode }); paintSettings(); } catch (e) { fail(t("errSave", e)); }
};
async function loadSettings() {
  try { settings = await invoke("settings"); applyTheme(settings.theme || ""); paintSettings(); } catch (e) { fail(t("errLoadSettings", e)); }
}

// ---------- advanced (Moonlight's own options; a missing key = Auto / default) ----------
let adv = {};
const ADV_SWITCH = { adv_hdr: false, adv_audio_host: false, adv_pacing: false, adv_vsync: true };  // shown when unset
const advSave = async () => {
  try { adv = await invoke("save_advanced", { adv }); } catch (e) { fail(t("errSave", e)); }
  paintAdv();
};
function paintAdv() {
  for (const seg of document.querySelectorAll("#page-advanced .seg"))
    for (const b of seg.children) b.setAttribute("aria-pressed", String(String(adv[seg.dataset.adv] ?? "") === b.dataset.v));
  for (const [id, d] of Object.entries(ADV_SWITCH)) $(id).setAttribute("aria-checked", String(adv[id] ?? d));
  $("adv_bitrate").value = adv.adv_bitrate || 20;
  $("bitrateVal").textContent = adv.adv_bitrate ? adv.adv_bitrate + " Mbps" : t("autoDot");
  $("bitrateAuto").hidden = !adv.adv_bitrate;
}
for (const seg of document.querySelectorAll("#page-advanced .seg"))
  for (const b of seg.children) b.onclick = () => {
    const k = seg.dataset.adv;
    if (b.dataset.v) adv[k] = k === "adv_fps" ? Number(b.dataset.v) : b.dataset.v; else delete adv[k];
    advSave();
  };
for (const id of Object.keys(ADV_SWITCH)) $(id).onclick = () => { adv[id] = !(adv[id] ?? ADV_SWITCH[id]); advSave(); };
$("adv_bitrate").oninput = (e) => { $("bitrateVal").textContent = e.target.value + " Mbps"; };
$("adv_bitrate").onchange = (e) => { adv.adv_bitrate = Number(e.target.value); advSave(); };
$("bitrateAuto").onclick = () => { delete adv.adv_bitrate; advSave(); };
$("advReset").onclick = () => { adv = {}; advSave(); };
$("advancedBtn").onclick = () => go("advanced");
async function copyDiag() {
  try { await navigator.clipboard.writeText(await invoke("diagnostics")); toast(t("diagCopied")); } catch (e) { fail(t("errDiag", e)); }
}
$("copyDiag").onclick = copyDiag;
$("advBack").onclick = () => go("settings");
async function loadAdvanced() {
  try { adv = await invoke("advanced"); paintAdv(); } catch (e) { fail(t("errLoadSettings", e)); }
}

// ---------- boot ----------
// shortcut: the backend sends bare strings, so failures are told apart by wording; send a kind with the event if one slips through
listen("toast", (e) => toast(e.payload, /^(Couldn't|Stream error|Update failed|Start at login:)|tried to connect/.test(e.payload)));
listen("state-changed", () => { hostSig = ""; refresh(); });
listen("session-changed", () => loadHosts(true).then(() => { paintStrip(); paintStar(); }));
listen("hosts-changed", () => loadHosts(true));
listen("play-stage", (e) => {
  const ui = hostUi.get(e.payload.ip);
  if (ui?.busy && e.payload.run === ui.run) { ui.stage = e.payload.text; ui.repaint?.(); }  // not a cancelled attempt's
});
// ---------- guests (This PC): people on other Tailscale accounts ----------
let guestState = { guests: [], pending: [], streaming: null, mac: false };
const asked = new Set();   // request ids already shown as a dialog
const EXPIRY = [[t("exp1h"), 3600], [t("exp1d"), 86400], [t("exp1w"), 604800], [t("expNone"), null]];
const left = (at) => { const s = at - Date.now() / 1000; return s <= 0 ? t("expired") : s < 5400 ? t("minLeft", Math.ceil(s / 60)) : s < 172800 ? t("hLeft", Math.ceil(s / 3600)) : t("dLeft", Math.ceil(s / 86400)); };
function paintGuests() {
  const g = guestState, box = $("guestList");
  box.replaceChildren(...g.guests.map((x) => {
    const chips = [[t("chipView"), true], [t("chipInput"), x.perms.input], [t("chipClipboard"), x.perms.clipboard], [t("filesCaps"), x.perms.files]].filter(c => c[1]).map(c => h("span.tag", {}, c[0]));
    return h("div.guest-row", {},
      h("div.grow", {}, h("div.nm", {}, h("b", {}, x.name), x.name !== x.login && h("span.muted.small", {}, "  " + x.login)),
        h("div.chips", {}, chips, h("span.mono.tiny.muted", {}, x.expires ? left(x.expires) : t("noTimeLimit")), !x.ask && h("span.mono.tiny.muted", {}, t("noAsking")))),
      x.streaming && h("span.tag.live", {}, t("tagStreaming")),
      Object.assign(h("button.btn-line", { "aria-label": t("removeAria", x.login) }, t("remove")), { onclick: () => removeGuest(x) }));
  }));
  $("guestMacNote").hidden = !g.mac;
  $("guestBar").hidden = !g.streaming;
  if (g.streaming) $("guestBarText").textContent = t("guestStreaming", g.streaming.client || t("aDeviceCap"), g.streaming.login, kindName());
  for (const p of g.pending) if (!asked.has(p.id)) { asked.add(p.id); askDialog(p); }
  paintPair();
}
// pairing code: a friend types this PC's code and the password in their Solinear, so nobody types logins here
const pairBoxes = [["input", t("permInput")], ["clipboard", t("permClip")], ["files", t("permFiles")]].map(([k, label]) => {
  const i = h("input", { type: "checkbox", onchange: () => savePair() });
  $("pairPerms").append(h("label.opt", {}, i, label));
  return [k, i];
});
let pairExpiry = 86400;
$("pairExpiry").append(...EXPIRY.map(([label, secs]) => h("button", { onclick: () => { pairExpiry = secs; savePair(); } }, label)));
// runs every few seconds: it never touches the password field or its message
const fmtCode = (s) => s.replace(/\D/g, "").slice(0, 9).replace(/(\d{3})(?=\d)/g, "$1 ");  // "482 913 076"
function paintPair() {
  const p = guestState.pair, mac = guestState.mac;
  if (!p) return;
  $("pairOn").setAttribute("aria-checked", String(p.on));
  $("pairOn").disabled = !p.ask && !p.has_password;
  [...$("pairMode").children].forEach((b, n) => b.setAttribute("aria-pressed", String(!n === p.ask)));
  $("pairPwRow").hidden = p.ask;
  $("pairCode").textContent = fmtCode(p.code);
  if (document.activeElement !== $("pairLink")) $("pairLink").value = p.link;
  $("pairInvite").disabled = !p.on || !p.link;
  $("pairPw").placeholder = p.has_password ? t("pairPwSet") : t("pairPwNew");
  $("pairIntro").textContent = mac ? t("guestIntroMac") : t("guestIntro");
  for (const [k, i] of pairBoxes) { i.checked = mac || p.perms[k]; i.disabled = mac; }
  pairExpiry = p.expires_in ?? null;
  [...$("pairExpiry").children].forEach((b, n) => b.setAttribute("aria-pressed", String(EXPIRY[n][1] === pairExpiry)));
}
async function pairCall(cmd, args) {
  try { guestState = await invoke(cmd, args); paintGuests(); return true; } catch (e) { fail(t("errSave", e)); paintPair(); return false; }
}
function savePair(on = guestState.pair.on, ask = guestState.pair.ask) {
  return pairCall("pair_code_set", { on, ask, ...Object.fromEntries(pairBoxes.map(([k, i]) => [k, i.checked])), expires_in: pairExpiry });
}
$("pairOn").onclick = () => savePair(!guestState.pair.on);
$("pairNew").onclick = () => pairCall("pair_code_new");
$("pairCopy").onclick = async () => {
  try { await navigator.clipboard.writeText($("pairCode").textContent); toast(t("copied")); } catch (e) { fail(t("errCopy", e)); }
};
[...$("pairMode").children].forEach((b, n) => { b.onclick = () => savePair(undefined, !n); });
$("pairShare").onclick = () => invoke("open_link", { url: "https://login.tailscale.com/admin/machines" }).catch(() => {});
$("pairPwSave").onclick = async () => {
  const pw = $("pairPw").value;
  if ([...pw].length < 6) { $("pairPwMsg").textContent = t("pairPwShort"); return; }
  if (await pairCall("pair_code_password", { password: pw })) { $("pairPw").value = ""; $("pairPwMsg").textContent = t("pairSaved"); }
};
$("pairPw").onkeydown = (e) => { if (e.key === "Enter") $("pairPwSave").click(); };
$("pairLinkSave").onclick = async () => {
  try { guestState = await invoke("pair_code_link", { link: $("pairLink").value }); paintGuests(); $("pairLinkMsg").textContent = t("pairSaved"); }
  catch { $("pairLinkMsg").textContent = t("pairLinkBad"); }
};
$("pairLink").onkeydown = (e) => { if (e.key === "Enter") $("pairLinkSave").click(); };
$("pairInvite").onclick = async () => {
  const p = guestState.pair;
  try { await navigator.clipboard.writeText(t("inviteMsg", p.link, fmtCode(p.code)) + (p.ask ? "" : "\n" + t("inviteMsgPw"))); toast(t("inviteCopied")); } catch (e) { fail(t("errCopy", e)); }
};
// guest side (Devices): the code finds the PC among those shared with this account, its owner's password lets us in
{
  const code = $("codeIn"), pw = $("codePw"), err = $("codeMsg"), go = $("codeBtn");
  code.oninput = () => { code.value = fmtCode(code.value); };
  // a pasted invite (or the clipboard, with no text): its code goes into the field, its share link is kept for Connect
  let link = "", run = 0;   // run: the search going on; Cancel and a new Connect end the old one
  const invite = async (text) => {
    try {
      const r = await invoke("pair_invite", { text });
      if (r.code) code.value = fmtCode(r.code);
      if (r.link) link = r.link;
      err.textContent = r.code || r.link ? "" : t("codeNoInvite");
    } catch (e) { err.textContent = t("errCode", e); }
  };
  code.onpaste = (e) => { e.preventDefault(); invite(e.clipboardData.getData("text")); };
  $("codePaste").onclick = () => invite(null);
  const busy = (on) => { go.textContent = t(on ? "btnCancel" : "btnConnect"); code.disabled = pw.disabled = $("codePaste").disabled = on; };
  $("codeForm").onsubmit = async (ev) => {
    ev.preventDefault();
    if (run) { run = 0; busy(false); err.textContent = ""; return; }   // Cancel
    if (code.value.replace(/\D/g, "").length !== 9) { err.textContent = t("codeDigits"); code.focus(); return; }
    const mine = (run = ++runSeq);
    busy(true); err.textContent = t("codeLooking");
    const args = { code: code.value, password: pw.value, skip: [] }, until = Date.now() + 180000;
    let r;
    for (let opened = false; ; ) {
      try { r = await invoke("pair_connect", args); } catch (e) { r = { error: "", text: t("errCode", e) }; }
      if (run !== mine) return;   // cancelled: stop looking
      // no PC shared with us has the code yet: the invite's link shares it, so open that and look again until it shows up
      if (!link || !["none", "closed"].includes(r.error) || Date.now() > until) break;
      if (!opened) { opened = true; invoke("open_link", { url: link }).catch(() => {}); }
      err.textContent = t("codeAccept");
      args.skip = r.no || [];
      await new Promise((f) => setTimeout(f, 3000));
      if (run !== mine) return;
    }
    run = 0; busy(false);
    if (!r.ok) {
      err.textContent = r.text || t({ digits: "codeDigits", closed: "codeClosed", password: "codeNeedPw", denied: "codeDenied", wrong: "codeWrong", locked: "codeLocked", wait: "codeWait" }[r.error] || "codeNone", r.n);
      if (["password", "wrong"].includes(r.error)) pw.focus();
      return;
    }
    code.value = pw.value = err.textContent = ""; link = "";
    // the PC answers us now: its card appears, and connecting is a normal guest connection (once more if it was slow)
    let btn;
    for (let i = 0; i < 2 && !btn; i++) { await loadHosts(true); btn = document.querySelector(`.card.host[data-host="${r.ip}"] .go`); }
    toast(t(btn ? "codeJoined" : "codeJoinedLater", r.name));
    btn?.click();
  };
}
async function loadGuests() {
  try { guestState = await invoke("guests"); paintGuests(); } catch (e) { /* not hosting: nothing to show */ }
}
function askDialog(p) {
  const kind = kindName();
  const close = () => { back.remove(); clearTimeout(timer); };
  const answer = async (allow) => { close(); try { guestState = await invoke("guest_answer", { id: p.id, allow }); paintGuests(); } catch (e) { fail(t("errAnswer", e)); } };
  const back = h("div.modal", { "data-ask": p.id }, h("div.dlg", { role: "alertdialog", "aria-label": t("wantsStreamAria", p.login, kind) },
    h("p", {}, h("b", {}, p.login), t("wantsStreamTail", kind)),
    h("p.muted.tiny", {}, t("fromDevice", p.device || t("aDevice"))),
    h("div.row", {}, Object.assign(h("button.btn-line", {}, t("deny")), { onclick: () => answer(false) }), Object.assign(h("button.btn", {}, t("allowCaps")), { onclick: () => answer(true) }))));
  const timer = setTimeout(close, 60000);
  openDlg(back);
}
function removeGuest(x) {
  const close = () => back.remove();
  const back = h("div.modal", {}, h("div.dlg", { role: "alertdialog", "aria-label": t("removeAria", x.login) },
    h("p", {}, t("removeQ", x.login)),
    h("p.muted.tiny", {}, t("removeSub")),
    h("div.row", {}, Object.assign(h("button.btn-line", {}, t("cancel")), { onclick: close }),
      Object.assign(h("button.btn", {}, t("removeCaps")), { onclick: async () => { close(); try { guestState = await invoke("guest_remove", { login: x.login }); paintGuests(); } catch (e) { fail(t("errRemove", e)); } } }))));
  back.onclick = (e) => e.target === back && close();
  openDlg(back);
}
$("guestAdd").onclick = () => {
  const mac = guestState.mac;
  const login = h("input", { type: "text", placeholder: "friend@example.com", "aria-label": t("guestLoginAria"), autocomplete: "off" });
  const name = h("input", { type: "text", placeholder: t("nameOpt"), "aria-label": t("nameAria") });
  const box = (label, on) => { const i = h("input", { type: "checkbox" }); i.checked = on; i.disabled = mac; return [i, h("label.opt", {}, i, label)]; };
  const [input, inputL] = box(t("permInput"), true), [clip, clipL] = box(t("permClip"), false), [files, filesL] = box(t("permFiles"), false);
  const ask = h("input", { type: "checkbox" }); ask.checked = true;
  let expiry = 86400;
  const seg = h("div.seg.sm", { role: "group", "aria-label": t("accessLasts") }, EXPIRY.map(([label, secs]) => {
    const b = h("button", { "aria-pressed": String(secs === expiry) }, label);
    b.onclick = () => { expiry = secs; for (const x of seg.children) x.setAttribute("aria-pressed", String(x === b)); };
    return b;
  }));
  const err = h("p.muted.tiny", { role: "alert" }, "");
  const close = () => back.remove();
  const go = Object.assign(h("button.btn", {}, t("addCaps")), { onclick: async () => {
    try {
      guestState = await invoke("guest_add", { login: login.value, name: name.value, input: input.checked, clipboard: clip.checked, files: files.checked, expires_in: expiry, ask: ask.checked });
      close(); paintGuests();
    } catch (e) { err.textContent = String(e); }
  } });
  const share = Object.assign(h("button.btn-line", {}, t("openMachines")), { onclick: () => invoke("open_link", { url: "https://login.tailscale.com/admin/machines" }).catch(() => {}) });
  const back = h("div.modal", {}, h("div.dlg", { role: "dialog", "aria-label": t("addGuest") },
    h("p", {}, h("b", {}, t("addGuest"))),
    h("ol.small.muted", {},
      h("li", {}, t("guestStep1")),
      h("li", {}, t("guestStep2")),
      h("li", {}, t("guestStep3"))),
    share,
    h("label.fld", {}, t("tsLogin"), login), h("label.fld", {}, t("nameOpt"), name),
    h("p.muted.tiny", {}, mac ? t("guestIntroMac") : t("guestIntro")),
    inputL, clipL, filesL,
    h("p.muted.tiny", {}, t("accessLasts")), seg,
    h("label.opt", {}, ask, t("askEach")),
    err,
    h("div.row", {}, Object.assign(h("button.btn-line", {}, t("cancel")), { onclick: close }), go)));
  back.onclick = (e) => e.target === back && close();
  openDlg(back);
};
$("guestEnd").onclick = async () => { try { guestState = await invoke("guest_end"); paintGuests(); } catch (e) { fail(t("errGuestEnd", e)); } };
listen("guest-request", () => loadGuests());
listen("guests-changed", () => loadGuests());
listen("guest-stream", () => loadGuests());
setInterval(() => { if (S?.is_host) loadGuests(); }, 5000);   // time left, and a request that arrived while the window was away
loadGuests();

// ---------- activity (This PC): what happened on this computer lately ----------
const ACT = { stream_start: t("actConnected"), stream_end: t("actDisconnected"), guest_allow: t("actGuestAllow"), guest_deny: t("actGuestDeny"), guest_end: t("actGuestEnd"), pair_ok: t("actPairOk"), pair_fail: t("actPairFail"), pair_deny: t("actPairDeny"), pair_lock: t("actPairLock"), file: t("actFile"), link: t("actLink"), peek: t("actPeek"), agent: t("actAgent"), ai: t("actAi"), wake: t("actWake"), restart: t("actRestart") };
const ago = (at) => { const s = Math.max(0, (Date.now() - at) / 1000); return s < 60 ? t("justNow") : s < 3600 ? t("minAgo", Math.floor(s / 60)) : s < 86400 ? t("hAgo", Math.floor(s / 3600)) : t("dAgo", Math.floor(s / 86400)); };
async function loadActivity() {
  try {
    const rows = await invoke("activity");
    $("activityList").replaceChildren(...(rows.length ? rows.map((x) => h("div.guest-row", {},
      h("div.grow", {}, h("b", {}, x.who || "?"), " " + (ACT[x.kind] || x.kind), x.detail && h("span.muted.small", {}, "  " + x.detail)),
      h("span.mono.tiny.muted", {}, ago(x.t)))) : [h("p.muted.small", {}, t("nothingYet"))]));
  } catch (e) { /* nothing to show */ }
}
setInterval(() => { if (!document.hidden && !$("page-thispc").hidden) loadActivity(); }, 10000);   // only while it is on screen
loadActivity();

// ---------- updates (builds from GitHub): the strip at the bottom of the sidebar ----------
// state: ready (Build N is ready) | dl (downloading, installing) | err (failed, Retry)
const upd = { current: null, build: null, beta: false, notes: "", state: "ready", err: "", p: null, dismissed: null };
const latestBuild = () => settings?.beta_updates ? 0 : Math.max(upd.current || 0, upd.build || 0);  // what the devices should be running (none on beta: other PCs update on their own channel)
function paintStrip() {
  const strip = $("strip"), installing = upd.state === "dl" && upd.p?.stage === "installing";
  strip.hidden = !upd.build || upd.dismissed === upd.build;
  if (strip.hidden) return;
  const dl = upd.state === "dl", err = upd.state === "err", p = upd.p || {};
  const waits = !dl && !err && live;  // never mid-stream: the button waits for the stream to end
  $("sTitle").textContent = err ? t("updFailed") : installing ? t("updInstalling", upd.build) : dl ? t("updDownloading", upd.build) : t(upd.beta ? "updReadyBeta" : "updReady", upd.build);
  $("sSub").textContent = err ? upd.err : installing ? t("updRestarts") : dl ? (p.total ? t("ofTotal", mb(p.done), mb(p.total)) : t("starting"))
    : waits ? t("updWaits") : t("updHave", upd.current);
  $("sNew").hidden = dl || err || !upd.notes;
  $("sBtn").hidden = installing; $("sBtn").textContent = err ? t("retry") : t("update"); $("sBtn").disabled = dl || waits;
  $("sBar").hidden = !dl; $("sFill").style.width = (installing || !p.total ? 100 : (p.done / p.total) * 100) + "%";
  $("sX").hidden = installing; strip.classList.toggle("err", err);
  $("sNotes").hidden = $("sNotes").hidden || dl || err; $("sNotes").textContent = upd.notes;
}
async function checkUpdate() {
  let u;
  try { u = await invoke("update_check"); } catch (e) { return null; }
  if (u.current != null && !$("version").dataset.b) { $("version").dataset.b = 1; $("version").textContent += t("buildSuffix", u.current); }
  if (upd.state === "dl") return u;
  const changed = latestBuild();
  Object.assign(upd, { current: u.current, build: u.available, beta: !!u.beta, notes: u.notes || "" });
  paintStrip();
  if (latestBuild() !== changed) { hostSig = ""; loadHosts(); }  // device badges compare with it
  return u;
}
$("checkUpd").onclick = async () => {
  const b = $("checkUpd"); b.disabled = true; b.textContent = t("checking");
  updAt = Date.now();
  const u = await checkUpdate();
  b.disabled = false; b.textContent = t("checkUpd");
  if (!u || !u.reached) toast(t("updCantCheck"), true);
  else if (u.available) { upd.dismissed = 0; paintStrip(); toast(t(u.beta ? "updReadyBeta" : "updReady", u.available)); }
  else toast(t("updLatest", u.current ?? "?"));
};
$("sNew").onclick = () => { $("sNotes").hidden = !$("sNotes").hidden; };
$("sX").onclick = () => { upd.dismissed = upd.build; paintStrip(); };
$("sBtn").onclick = async () => {
  upd.state = "dl"; upd.err = ""; upd.p = null; paintStrip();
  const poll = setInterval(async () => { try { upd.p = await invoke("update_progress"); paintStrip(); } catch {} }, 500);
  try { await invoke("update_install"); }  // the app quits and reopens as the new build
  catch (e) { upd.state = "err"; upd.err = String(e); }
  clearInterval(poll); paintStrip();
};

// ---------- star card: after the 3rd stream, once more 10 streams after "Not now", then never; not mid-stream ----------
const star = (k, d) => Number(localStorage.getItem(k) ?? d);
const starSet = (k, v) => localStorage.setItem(k, v);
function paintStar() { const at = star("starAt", 3); $("star").hidden = !!live || !at || star("starN", 0) < at; }
listen("streamed", () => starSet("starN", star("starN", 0) + 1));
$("starYes").onclick = () => { starSet("starAt", 0); paintStar(); invoke("open_link", { url: "https://github.com/v7ren/solinear" }).catch(() => {}); };
$("starNo").onclick = () => { starSet("starAt", star("starAt", 3) === 3 ? star("starN", 0) + 10 : 0); paintStar(); };
paintStar();

let updAt = 0;  // GitHub allows 60 unsigned calls an hour per IP: at most one check every 10 minutes
const checkSoon = () => { if (Date.now() - updAt > 10 * 60 * 1000) { updAt = Date.now(); checkUpdate(); } };
checkSoon();
setInterval(checkSoon, 30 * 60 * 1000);
window.addEventListener("focus", checkSoon);  // coming back to the window after a while shows a new build without a restart
window.__TAURI__.app?.getVersion?.().then(v => ($("version").textContent = "v" + v)).catch(() => {});
go(sessionStorage.getItem("page") || "devices");
sessionStorage.removeItem("page");
loadSettings();
loadAdvanced();
refresh();
setInterval(() => { if (!signing) refresh(); }, 15000);
document.addEventListener("visibilitychange", () => { if (!document.hidden && !signing) refresh(); });
window.addEventListener("focus", () => { if (!signing) refresh(); }); // pick up permissions allowed in System Settings
