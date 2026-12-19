// Loaded only when window.__TAURI__ is missing (opening the pages straight in a browser).
(() => {
  const listeners = {};
  let st = { signed_in: false, account: "you@example.com", device_name: "Laptop", is_host: false, can_host: true, mac: false, missing: [], error: null, start_at_login: false };
  let settings = { quality: "auto", display_mode: "borderless", reverse_scroll: false, match_keys: true, ai_control: false, ai_shell: false, privacy_blackout: false, privacy_lock: false, notify_connect: true, beta_updates: false, experimental_solclient: false, language: localStorage.getItem("lang") || "", theme: localStorage.getItem("theme") || "" };
  const hosts = [
    { name: "Gaming-PC", ip: "100.64.0.2", os: "windows", online: true, direct: true, ms: 12, path: "Direct · 12 ms", sleep: 1, this_device: true, share: 1,
      screens: [{ id: "\\\\.\\DISPLAY1", name: "Display 1", w: 2560, h: 1440, primary: true }, { id: "\\\\.\\DISPLAY2", name: "Display 2", w: 1920, h: 1080, primary: false }] },
    { name: "Office PC", ip: "100.64.0.4", os: "windows", online: true, direct: false, ms: 180, build: 40, update: 1, path: "Relayed through Hong Kong · 180 ms", screens: [{ id: "1", name: "Display 1", w: 1920, h: 1080, primary: true }] },
    { name: "Studio Mac", ip: "100.64.0.3", os: "mac", online: false, wakeable: true, direct: false, ms: null, screens: [{ id: "1", name: "Built-in", w: 3024, h: 1964, primary: true }] },
  ];
  const q = new URLSearchParams(location.search);
  // sample wallpapers, drawn here (the app shows each own PC's real one); ?nowp: none
  const svg = (body) => "data:image/svg+xml," + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 160 90" preserveAspectRatio="xMidYMid slice">${body}</svg>`);
  const walls = {
    "100.64.0.2": svg('<defs><linearGradient id="s" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#2b1b4a"/><stop offset=".55" stop-color="#d9566b"/><stop offset="1" stop-color="#ffb36b"/></linearGradient></defs><rect width="160" height="90" fill="url(#s)"/><circle cx="112" cy="52" r="11" fill="#ffe2a8"/><path d="M0 62 28 40 46 54 70 30 98 58 120 46 160 64V90H0Z" fill="#3a2449"/><path d="M0 74 34 58 62 70 92 56 126 72 160 62V90H0Z" fill="#1d1230"/>'),
    "100.64.0.4": svg('<defs><radialGradient id="b" cx=".55" cy=".6" r=".7"><stop offset="0" stop-color="#7fc4ff"/><stop offset=".45" stop-color="#2f6fe0"/><stop offset="1" stop-color="#0a1c4a"/></radialGradient></defs><rect width="160" height="90" fill="url(#b)"/><g fill="#bfe3ff" opacity=".55"><ellipse cx="88" cy="56" rx="38" ry="12" transform="rotate(-24 88 56)"/><ellipse cx="88" cy="56" rx="38" ry="10" transform="rotate(18 88 56)" opacity=".7"/></g>'),
    "100.64.0.3": svg('<defs><linearGradient id="h" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#8fc7e8"/><stop offset="1" stop-color="#f3d9b5"/></linearGradient></defs><rect width="160" height="90" fill="url(#h)"/><path d="M0 52C40 36 70 60 110 44S160 42 160 42V90H0Z" fill="#7ea86a"/><path d="M0 66C36 54 80 76 120 60S160 62 160 62V90H0Z" fill="#4f7d4a"/>'),
    "100.64.0.9": svg('<rect width="160" height="90" fill="#fff"/>'),   // a friend's PC: must never show
  };
  if (q.has("white")) walls["100.64.0.2"] = svg('<rect width="160" height="90" fill="#fff"/>');   // the hardest picture for the chips
  const guestMock = { mac: q.has("mac"), guests: [], pending: q.has("ask") ? [{ id: 1, login: "friend@example.com", device: "Pixel 8" }] : [], streaming: null,
    pair: { on: false, ask: true, code: "482913076", link: q.has("link") ? "https://login.tailscale.com/admin/invite/mock" : "", has_password: false, perms: { input: true, clipboard: false, files: false }, expires_in: 86400 } };
  let joined = q.has("shared"), codeTries = 5, sharedIn = 0;   // pair_connect: code 482 913 076, password "hunter22"; ?unshared: that PC shows up on the 3rd try (after the invite's link)
  let mockT = 0;
  let adv = q.has("adv") ? { adv_fps: 60, adv_bitrate: 40, adv_codec: "HEVC" } : {};
  if (!q.has("nowp")) hosts.forEach((x, i) => (x.wallpaper = "w" + i));
  if (q.has("signedin")) st.signed_in = true;
  if (q.has("empty")) hosts.length = 0;
  if (q.has("mac")) st.mac = true;
  if (q.has("host")) st.is_host = true;
  const page = q.get("page");   // preview a page: ?signedin&page=thispc
  if (page) addEventListener("load", () => {
    document.querySelector(`.nav[data-page="${page === "advanced" ? "settings" : page}"]`)?.click();
    if (page === "advanced") document.getElementById("advancedBtn").click();
    document.getElementById("tab-" + q.get("tab"))?.click();   // ?page=settings&tab=stream
  });
  const wait = (ms, v) => new Promise(r => setTimeout(() => r(v), ms));
  const cmds = {
    state: () => ({ ...st }),
    sign_in: async () => { setTimeout(() => { st.signed_in = true; emit("state-changed"); }, 2500); return { url: "https://login.tailscale.com/a/mock" }; },
    switch_account: async () => { st.signed_in = false; setTimeout(() => { st.signed_in = true; st.account = "other@example.com"; emit("state-changed"); }, 2500); return { url: "https://login.tailscale.com/a/mock2" }; },
    set_hosting: ({ enabled }) => { st.is_host = enabled; return { ...st }; },
    set_autostart: ({ enabled }) => { st.start_at_login = enabled; return { ...st }; },
    hosts: () => (joined ? [...hosts, { name: "Friend-PC", ip: "100.64.0.9", os: "windows", online: true, direct: false, ms: 60, shared: true, owner: "friend@example.com", path: "Relayed · 60 ms", screens: [] }] : hosts),
    guests: () => guestMock,
    guest_add: ({ login, name, input, clipboard, files, expires_in, ask }) => { guestMock.guests.push({ login, name: name || login, ask, expires: expires_in ? Date.now() / 1000 + expires_in : null, perms: { view: true, input, clipboard, files }, admitted: false, streaming: false }); return guestMock; },
    guest_remove: ({ login }) => { guestMock.guests = guestMock.guests.filter(g => g.login !== login); return guestMock; },
    guest_answer: () => { guestMock.pending = []; return guestMock; },
    guest_end: () => { guestMock.streaming = null; return guestMock; },
    pair_code_set: ({ on, ask, input, clipboard, files, expires_in }) => { Object.assign(guestMock.pair, { on: on && (ask || guestMock.pair.has_password), ask, perms: { input, clipboard, files }, expires_in }); return guestMock; },
    pair_code_password: () => { guestMock.pair.has_password = true; return guestMock; },
    pair_code_new: () => { guestMock.pair.code = String(Math.floor(Math.random() * 1e9)).padStart(9, "0"); return guestMock; },
    pair_code_link: ({ link }) => { if (link && !/^https:\/\/login\.tailscale\.com\/[\w\/.~?=&%+-]+$/.test(link)) throw "bad link"; guestMock.pair.link = link; return guestMock; },
    pair_invite: ({ text }) => {   // null = the clipboard: a whole invite here
      text ??= "Stream my PC with Solinear:\n1. Open https://login.tailscale.com/admin/invite/mock and accept\n2. In Solinear: Devices → Connect with a code → 482 913 076";
      const link = text.match(/https:\/\/login\.tailscale\.com\/[\w\/.~?=&%+-]+/), code = text.replace(/\S*:\/\/\S*/g, "x").match(/(?<!\d)(\d ?){8}\d(?!\d)/);
      return { code: code && code[0].replace(/ /g, ""), link: link && link[0] };
    },
    pair_connect: async ({ code, password }) => {
      await wait(500);
      if (q.has("unshared") && ++sharedIn < 3) return { ok: false, error: "none", no: [] };
      if (code.replace(/\s/g, "") !== "482913076") return { ok: false, error: q.has("closed") ? "closed" : "none" };
      if (codeTries <= 0) return { ok: false, error: "wait", n: 14 };
      if (q.has("deny")) return { ok: false, error: "denied" };   // an "Ask me each time" PC whose owner says no
      if (!password) return { ok: false, error: "password" };
      if (password !== "hunter22") return --codeTries ? { ok: false, error: "wrong", n: codeTries } : { ok: false, error: "locked", n: 15 };
      joined = true;
      return { ok: true, ip: "100.64.0.9", name: "Friend-PC" };
    },
    set_language: () => settings,
    set_theme: ({ theme }) => (settings = { ...settings, theme }),
    wallpaper: ({ ip }) => (walls[ip] ? { id: hosts.find((x) => x.ip === ip)?.wallpaper, url: walls[ip] } : null),
    set_beta_updates: ({ enabled }) => (settings = { ...settings, beta_updates: enabled }),
    set_experimental_client: ({ on }) => (settings = { ...settings, experimental_solclient: on }),
    ai_setup: () => ({ claude: !q.has("noclaude"), config: "{}" }),
    ai_add_claude: async () => { await wait(600); return { new: true }; },
    open_link: () => ({ ok: true }),
    host_action: () => ({ status: true }),
    settings: () => settings,
    save_settings: (s) => (settings = s),
    advanced: () => adv,
    save_advanced: ({ adv: a }) => (adv = a),
  choose_inbox: () => (settings = { ...settings, inbox: "C:\\Users\\me\\Downloads\\Solinear" }),
  pick_and_send: () => ({ ok: true, files: 2 }),
  send_files: () => ({ ok: true, files: 1 }),
  approve_state: () => ({ ask: false, approver: null, enrol: null, pending: [] }),
  set_agent_mode: ({ enabled }) => (settings = { ...settings, agent_mode: enabled, agents: ["Claude"] }),
  set_ai: ({ control, shell }) => (settings = { ...settings, ai_control: control, ai_shell: control && shell }),
    update_check: () => ({ current: 41, reached: !q.has("offline"), available: q.has("update") || (q.has("beta") && settings.beta_updates) ? 42 : null, beta: q.has("beta") && !!settings.beta_updates, notes: "Update this PC from another device.\nSafer updates: signed files." }),
    update_install: async () => { if (q.has("fail")) { await wait(2500); throw "The signature doesn't match."; } return new Promise(() => {}); },
    update_progress: () => { const t = (mockT ||= Date.now()); const d = Math.min(1, (Date.now() - t) / 8000); return { stage: d < 1 ? "downloading" : "installing", done: d * 43e6, total: 43e6 }; },
    session: () => (q.has("live") ? { ip: "100.64.0.2", name: "Gaming-PC", screen: 2, screens: 2 } : null),
    disconnect: () => ({ ok: true }),
    play: async ({ name }) => { await wait(1500); return name === "Studio Mac" ? { ok: false, error: "Studio Mac isn't reachable." } : { ok: true, error: null }; },
    fwd: ({ name, args }) => (cmds[name] ? cmds[name](args) : null),   // the toolbar process forwards every call
    toolbar_info: () => ({ name: "Gaming-PC", ip: "100.64.0.2", os: new URLSearchParams(location.search).get("os") || "windows", screens: hosts[0].screens, current_screen: "\\\\.\\DISPLAY1",
      opts: { quality: "auto", size: null, fps: null, hdr: false, display_mode: "borderless" } }),
  };
  function emit(name, payload) { (listeners[name] || []).forEach(f => f({ event: name, payload })); }
  window.__mockEmit = emit;
  window.__TAURI__ = {
    core: { invoke: async (c, a) => { console.log("invoke", c, a); await wait(40); return cmds[c] ? cmds[c](a) : null; } },
    event: { listen: async (n, f) => { (listeners[n] ||= []).push(f); return () => {}; } },
  };
})();
