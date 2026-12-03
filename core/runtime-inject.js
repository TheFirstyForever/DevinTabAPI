// === DevinTabAPI runtime bridge — injected into the workspace render-dispatcher chunk ===
// Provides window.DevinTabAPI.registerTab() for plugin tabs with `dta_` type prefix.
// Zero dependencies on hardcoded minified jsx namespaces: the patcher rewrites OR.jsx
// to the dispatcher chunk's actual jsx namespace at injection time.
// Module-scope names added: DTA_HOST, DevinTabAPI init. Both unique-checked by patcher.
//
// The plugin mount context carries 6 API modules: chat, tab, session, ui, rpc, commands.
// HARD CSP CONSTRAINT: TrustedTypes forbids innerHTML/outerHTML/insertAdjacentHTML/
// DOMParser/template. EVERYTHING below uses createElement/textContent/appendChild only.
(function () {
  var registry = {};
  var RUNTIME_VERSION = 3;

  function typeOf(id) {
    return id.indexOf('dta_') === 0 ? id : 'dta_' + id;
  }

  // Registry mutation version counter — consumed by the patched menu-filter
  // useMemo as a dependency, so that installing/removing a tab at runtime
  // forces a recomputation of the '+' menu the next time it renders.
  // (React never sees in-place mutations of window.__dtaKt itself.)
  function dtaRegistryChanged() {
    try {
      window.__dtaKtVer = (window.__dtaKtVer || 0) + 1;
    } catch (_) {}
  }

  // ---------------------------------------------------------------------------
  // Shared helpers
  // ---------------------------------------------------------------------------

  function isVisibleEl(el) {
    if (!el || typeof el.getBoundingClientRect !== 'function') return false;
    var r;
    try { r = el.getBoundingClientRect(); } catch (_) { return false; }
    if (!r || r.width < 2 || r.height < 2) return false;
    try {
      var cs = window.getComputedStyle(el);
      if (cs.display === 'none' || cs.visibility === 'hidden') return false;
    } catch (_) {}
    return true;
  }

  function fireInputEvent(el, text) {
    var ev = null;
    try {
      ev = new InputEvent('input', { bubbles: true, inputType: 'insertText', data: text });
    } catch (_) {
      try { ev = new Event('input', { bubbles: true }); } catch (_) { ev = null; }
    }
    if (ev) { try { el.dispatchEvent(ev); } catch (_) {} }
  }

  function hasAllClasses(el, tokens) {
    if (!el || !el.classList) return false;
    for (var i = 0; i < tokens.length; i++) {
      if (!el.classList.contains(tokens[i])) return false;
    }
    return true;
  }

  // ---------------------------------------------------------------------------
  // ACP live tap — runtime piece of .devin/acp-tap-spec.md
  // The patched client bundle calls window.__dtaAcpTap(method, params) for every
  // incoming JSON-RPC notification. Install the hook before the transport init
  // below so early frames are never dropped just because the runtime is still
  // evaluating; the actual send helper is a hoisted function from the daemon-rpc
  // section and timers cannot fire before this module finishes executing.
  // ---------------------------------------------------------------------------

  var ACP_TAP_FLUSH_MS = 100;
  var ACP_TAP_MAX_FRAMES = 30;
  var acpTapFrames = [];
  var acpTapTimer = null;

  function acpTapReset() {
    acpTapFrames = [];
    if (acpTapTimer !== null) {
      clearTimeout(acpTapTimer);
      acpTapTimer = null;
    }
  }

  function acpTapFlush() {
    if (acpTapTimer !== null) {
      clearTimeout(acpTapTimer);
      acpTapTimer = null;
    }
    if (!acpTapFrames.length) return;
    var frames = acpTapFrames;
    acpTapFrames = [];
    try {
      daemonInvokeFireAndForget('acp.tap', { frames: frames });
    } catch (_) {}
  }

  window.__dtaAcpTap = function (method, params) {
    try {
      if (method !== 'session/update') return;
      acpTapFrames.push({ method: method, params: params });
      if (acpTapFrames.length >= ACP_TAP_MAX_FRAMES) {
        acpTapFlush();
      } else if (acpTapTimer === null) {
        acpTapTimer = setTimeout(function () {
          try { acpTapFlush(); } catch (_) {}
        }, ACP_TAP_FLUSH_MS);
      }
    } catch (_) {}
  };

  // ---------------------------------------------------------------------------
  // rpc — frontend side of docs/daemon-protocol.md
  // Lazy singleton WebSocket to ws://127.0.0.1:8793, indefinite reconnect with
  // backoff 500ms -> 10s, invoke queue while disconnected, subscriptions
  // re-registered after every reconnect, request ids 'fw-N'.
  // ---------------------------------------------------------------------------

  var rpcState = null;

  function rpcSend(st, str) {
    try {
      if (st.ws && st.ws.readyState === 1) {
        st.ws.send(str);
        return true;
      }
    } catch (_) {}
    return false;
  }

  function rpcRemoveFromQueue(st, id) {
    for (var i = st.queue.length - 1; i >= 0; i--) {
      if (st.queue[i].id === id) st.queue.splice(i, 1);
    }
  }

  // subscribe/unsubscribe control frames carry ids but we never await them —
  // responses with unknown pending ids are simply ignored in onmessage.
  function rpcSendCtrl(st, method, tab, channel) {
    var id = 'fw-' + (++st.counter);
    var str = null;
    try {
      str = JSON.stringify({
        jsonrpc: '2.0',
        id: id,
        method: method,
        params: { tab: tab, channel: channel },
      });
    } catch (_) { return; }
    rpcSend(st, str);
  }

  function rpcScheduleReconnect(st) {
    if (st.connectTimer) return;
    var delay = st.backoff;
    st.connectTimer = setTimeout(function () {
      st.connectTimer = null;
      rpcConnect(st);
    }, delay);
    st.backoff = Math.min(st.backoff * 2, 10000);
  }

  function rpcConnect(st) {
    if (st.ws && (st.ws.readyState === 0 || st.ws.readyState === 1)) return;
    var ws;
    try {
      ws = new WebSocket('ws://127.0.0.1:8793');
    } catch (_) {
      rpcScheduleReconnect(st);
      return;
    }
    st.ws = ws;

    ws.onopen = function () {
      st.backoff = 500;
      st.everConnected = true;
      // re-register all live subscriptions (covers first connect AND reconnects;
      // a fresh connection has no subscriptions server-side, so no dup risk)
      var key;
      for (key in st.subs) {
        var sub = st.subs[key];
        if (sub.callbacks.length) {
          rpcSendCtrl(st, 'subscribe', sub.tab, sub.channel);
        }
      }
      // flush queued invokes; drop ones that timed out while queued
      var q = st.queue;
      st.queue = [];
      for (var i = 0; i < q.length; i++) {
        var item = q[i];
        if (!st.pending[item.id]) continue;
        if (rpcSend(st, item.str)) {
          st.pending[item.id].sent = true;
        } else {
          st.queue.push(item);
        }
      }
      // internal open hooks (dynamic plugin loader resync) — fire-and-forget,
      // a failing hook must never break the connection pipeline
      if (st.openHooks) {
        for (var hi = 0; hi < st.openHooks.length; hi++) {
          try { st.openHooks[hi](); } catch (_) {}
        }
      }
    };

    ws.onmessage = function (ev) {
      var msg = null;
      try { msg = JSON.parse(ev.data); } catch (_) { return; }
      if (!msg || typeof msg !== 'object') return;
      // response frame: has id + result/error
      if (msg.id != null && ('result' in msg || 'error' in msg)) {
        var p = st.pending[msg.id];
        if (p) {
          delete st.pending[msg.id];
          clearTimeout(p.timer);
          if (msg.error) {
            var err = new Error((msg.error && msg.error.message) || 'rpc error');
            err.code = msg.error && msg.error.code;
            err.data = msg.error && msg.error.data;
            try { p.reject(err); } catch (_) {}
          } else {
            try { p.resolve(msg.result); } catch (_) {}
          }
        }
        return;
      }
      // push frame: {"method":"push","params":{"tab","channel","payload"}}
      if (msg.method === 'push' && msg.params) {
        var key = String(msg.params.tab) + '|' + String(msg.params.channel);
        var sub = st.subs[key];
        if (sub) {
          for (var i = 0; i < sub.callbacks.length; i++) {
            try { sub.callbacks[i](msg.params.payload); } catch (_) {}
          }
        }
        return;
      }
      // hello frame: informational diagnostics
      if (msg.method === 'hello') {
        st.hello = msg.params || null;
        return;
      }
    };

    ws.onclose = function () {
      if (st.ws === ws) st.ws = null;
      // invokes already sent can never be answered now — reject them.
      // unsent ones stay queued and flush after the reconnect.
      for (var id in st.pending) {
        var p = st.pending[id];
        if (p.sent) {
          delete st.pending[id];
          clearTimeout(p.timer);
          try { p.reject(new Error('rpc connection lost')); } catch (_) {}
        }
      }
      // ACP live frames are strictly ephemeral: never carry a partial batch
      // across a reconnect. The next frame after reconnect starts a fresh batch.
      try { acpTapReset(); } catch (_) {}
      rpcScheduleReconnect(st);
    };

    ws.onerror = function () {
      // per WS spec close always follows error; force it just in case
      try { ws.close(); } catch (_) {}
    };
  }

  function getRpcState() {
    if (rpcState) return rpcState;
    rpcState = {
      ws: null,
      backoff: 500,
      counter: 0,
      pending: {},
      queue: [],
      subs: {},
      connectTimer: null,
      hello: null,
      everConnected: false,
      // internal hooks fired on every successful (re)connect — used by the
      // dynamic plugin loader to resync whenever the daemon (re)appears
      openHooks: [],
    };
    rpcConnect(rpcState);
    return rpcState;
  }

  function rpcInvoke(st, tabId, method, params) {
    var id = 'fw-' + (++st.counter);
    var str = null;
    try {
      str = JSON.stringify({
        jsonrpc: '2.0',
        id: id,
        method: 'invoke',
        params: { tab: tabId, method: method, params: params },
      });
    } catch (_) {
      return Promise.reject(new Error('rpc invoke: params not serializable'));
    }
    return new Promise(function (resolve, reject) {
      // fast-fail when the daemon has never been seen this session: queueing
      // makes sense for transient drops (a connected daemon that momentarily
      // restarted), but a never-connected one is almost certainly not running
      // at all — hanging 30s per invoke freezes the whole workshop UI.
      // 3s still covers a daemon that is mid-startup right now.
      var timeoutMs = st.everConnected ? 30000 : 3000;
      var timer = setTimeout(function () {
        if (st.pending[id]) {
          delete st.pending[id];
          rpcRemoveFromQueue(st, id);
          reject(new Error(st.everConnected ? 'rpc invoke timeout' : 'daemon unavailable (never connected)'));
        }
      }, timeoutMs);
      st.pending[id] = { resolve: resolve, reject: reject, timer: timer, sent: false };
      if (rpcSend(st, str)) {
        st.pending[id].sent = true;
      } else {
        st.queue.push({ id: id, str: str });
      }
    });
  }

  // shared subscription core: the public rpc.subscribe ties the tab id to the
  // mounting plugin, while daemon-level channels (dynamic loader, workshop)
  // subscribe with an explicit service tab id. Same registry, same transport —
  // re-registration after reconnect covers both transparently.
  function rpcSubscribeCore(st, tabId, channel, cb) {
    if (typeof cb !== 'function') {
      throw new Error('DevinTabAPI rpc.subscribe: callback required');
    }
    var key = tabId + '|' + String(channel);
    var sub = st.subs[key];
    var first = false;
    if (!sub) {
      sub = { tab: tabId, channel: String(channel), callbacks: [] };
      st.subs[key] = sub;
      first = true;
    }
    sub.callbacks.push(cb);
    // first callback while connected: subscribe now. otherwise the
    // re-registration pass on open covers it (incl. reconnects).
    if (first && st.ws && st.ws.readyState === 1) {
      rpcSendCtrl(st, 'subscribe', tabId, String(channel));
    }
    var active = true;
    return function () {
      if (!active) return;
      active = false;
      var idx = sub.callbacks.indexOf(cb);
      if (idx !== -1) sub.callbacks.splice(idx, 1);
      if (!sub.callbacks.length) {
        if (st.subs[key] === sub) delete st.subs[key];
        if (st.ws && st.ws.readyState === 1) {
          rpcSendCtrl(st, 'unsubscribe', tabId, String(channel));
        }
      }
    };
  }

  // ---------------------------------------------------------------------------
  // daemon-level RPC (services implemented inside the daemon itself, not in a
  // per-tab backend): workshop.* / plugins.* — FRONT B CONTRACT:
  // the invoke envelope carries tab = the method's namespace prefix
  // ('workshop' for workshop.install, 'plugins' for plugins.listDynamic).
  // The daemon is expected to intercept these methods internally instead of
  // routing them to a backend process. Same transport, same connection.
  // ---------------------------------------------------------------------------

  function daemonNamespace(method) {
    var s = String(method || '');
    var i = s.indexOf('.');
    return i === -1 ? 'daemon' : s.slice(0, i);
  }

  function daemonInvoke(method, params) {
    var st = getRpcState();
    return rpcInvoke(st, daemonNamespace(method), method, params);
  }

  // Fire-and-forget daemon invoke: same invoke envelope as daemonInvoke, but no
  // pending entry, callback or retry queue. The daemon still gets an id because
  // the invoke dispatcher requires one; its response is simply ignored as an
  // unknown pending id. Used only for high-frequency telemetry-style traffic
  // where replaying stale frames after a reconnect would be worse than dropping.
  function daemonInvokeFireAndForget(method, params) {
    var st = getRpcState();
    if (!st.ws || st.ws.readyState !== 1) return false;
    var id = 'fw-' + (++st.counter);
    var str = null;
    try {
      str = JSON.stringify({
        jsonrpc: '2.0',
        id: id,
        method: 'invoke',
        params: { tab: daemonNamespace(method), method: method, params: params },
      });
    } catch (_) {
      return false;
    }
    return rpcSend(st, str);
  }

  function daemonSubscribe(tab, channel, cb) {
    var st = getRpcState();
    return rpcSubscribeCore(st, tab, channel, cb);
  }

  function buildRpcApi(ctx) {
    var tabId = ctx.id;
    return {
      invoke: function (method, params) {
        var st = getRpcState();
        return rpcInvoke(st, tabId, method, params);
      },
      subscribe: function (channel, cb) {
        var st = getRpcState();
        return rpcSubscribeCore(st, tabId, channel, cb);
      },
    };
  }

  // ---------------------------------------------------------------------------
  // ui — theme detection (MutationObserver)
  // ---------------------------------------------------------------------------

  function detectTheme() {
    try {
      var b = document.body;
      var de = document.documentElement;
      // Live recon: the client sets the literal theme class on BODY
      // (body.className === 'dark'), so exact body classes win over all
      // documentElement/media-query fallbacks.
      if (b && b.classList.contains('dark')) return 'dark';
      if (b && b.classList.contains('light')) return 'light';
      if (de.classList.contains('dark')) return 'dark';
      if (de.classList.contains('light')) return 'light';
      var dt = de.getAttribute('data-theme') || (b && b.getAttribute('data-theme')) || '';
      if (dt === 'dark') return 'dark';
      if (dt === 'light') return 'light';
    } catch (_) {}
    try {
      if (window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches) return 'dark';
    } catch (_) {}
    return 'light';
  }

  var themeState = null;

  function checkThemeChange() {
    var st = themeState;
    if (!st) return;
    var now = detectTheme();
    if (now !== st.current) {
      st.current = now;
      for (var i = 0; i < st.cbs.length; i++) {
        try { st.cbs[i](now); } catch (_) {}
      }
    }
  }

  function getThemeState() {
    if (themeState) return themeState;
    themeState = { cbs: [], current: detectTheme() };
    try {
      var obs = new MutationObserver(function () { checkThemeChange(); });
      obs.observe(document.documentElement, {
        attributes: true,
        attributeFilter: ['class', 'data-theme', 'style'],
      });
      if (document.body) {
        obs.observe(document.body, {
          attributes: true,
          attributeFilter: ['class', 'data-theme'],
        });
      }
    } catch (_) {}
    // OS-level theme flips matter when the client has no explicit class/attr
    try {
      var mq = window.matchMedia('(prefers-color-scheme: dark)');
      var onMq = function () { checkThemeChange(); };
      if (mq.addEventListener) mq.addEventListener('change', onMq);
      else if (mq.addListener) mq.addListener(onMq);
    } catch (_) {}
    return themeState;
  }

  // resolves a client CSS variable only when it holds a usable color value;
  // shadcn-style bare HSL components ("240 10% 3.9%") are rejected -> fallback
  function cssColorVar(name, fallback) {
    try {
      var v = window.getComputedStyle(document.documentElement).getPropertyValue(name);
      v = (v || '').replace(/^\s+|\s+$/g, '');
      if (/^(#|rgb\(|rgba\(|hsl\(|hsla\(|oklch\(|oklab\(|lab\(|lch\(|color\()/i.test(v)) return v;
    } catch (_) {}
    return fallback;
  }

  var TOAST_ACCENTS = {
    info: '#3b82f6',
    success: '#22c55e',
    warning: '#eab308',
    error: '#ef4444',
  };

  var toastContainer = null;

  function getToastContainer() {
    if (toastContainer && toastContainer.isConnected) return toastContainer;
    var c = document.createElement('div');
    c.className = 'dta-toast-container';
    c.style.cssText =
      'position:fixed;bottom:24px;right:24px;z-index:2147483647;' +
      'display:flex;flex-direction:column;align-items:flex-end;gap:8px;' +
      'pointer-events:none;max-width:360px';
    (document.body || document.documentElement).appendChild(c);
    toastContainer = c;
    return c;
  }

  function showToastImpl(message, type) {
    try {
      type = (type && TOAST_ACCENTS[type]) ? type : 'info';
      var dark = detectTheme() === 'dark';
      var bgFallback = dark ? '#27272a' : '#ffffff';
      var fgFallback = dark ? '#e4e4e7' : '#18181b';
      var borderFallback = dark ? 'rgba(255,255,255,0.09)' : 'rgba(0,0,0,0.09)';
      var bg = cssColorVar('--popover', cssColorVar('--card', bgFallback));
      var fg = cssColorVar('--popover-foreground', cssColorVar('--foreground', fgFallback));
      var border = cssColorVar('--border', borderFallback);
      var accent = TOAST_ACCENTS[type];
      var box = getToastContainer();
      var t = document.createElement('div');
      t.className = 'dta-toast dta-toast-' + type;
      t.style.cssText =
        'pointer-events:auto;position:relative;max-width:340px;min-width:180px;box-sizing:border-box;' +
        'padding:10px 14px 10px 12px;border-radius:8px;font-size:13px;line-height:1.45;' +
        'box-shadow:0 8px 24px rgba(0,0,0,0.28);' +
        'background:' + bg + ';color:' + fg + ';' +
        'border:1px solid ' + border + ';border-left:3px solid ' + accent + ';' +
        'opacity:0;transform:translateX(28px);' +
        'transition:opacity .22s ease,transform .22s ease;' +
        'word-break:break-word;white-space:pre-wrap;cursor:default';
      t.textContent = String(message);
      var removed = false;
      var dismiss = function () {
        if (removed) return;
        removed = true;
        t.style.opacity = '0';
        t.style.transform = 'translateX(28px)';
        setTimeout(function () {
          if (t.parentNode) t.parentNode.removeChild(t);
        }, 260);
      };
      box.appendChild(t);
      setTimeout(function () {
        t.style.opacity = '1';
        t.style.transform = 'translateX(0)';
      }, 20);
      var timer = setTimeout(dismiss, 4000);
      t.addEventListener('click', function () {
        clearTimeout(timer);
        dismiss();
      });
    } catch (_) {}
  }

  function buildUiApi() {
    var ui = {};
    Object.defineProperty(ui, 'theme', {
      get: function () { return detectTheme(); },
      enumerable: true,
    });
    ui.onThemeChange = function (cb) {
      if (typeof cb !== 'function') {
        throw new Error('DevinTabAPI ui.onThemeChange: callback required');
      }
      var st = getThemeState();
      st.cbs.push(cb);
      return function () {
        var idx = st.cbs.indexOf(cb);
        if (idx !== -1) st.cbs.splice(idx, 1);
      };
    };
    ui.showToast = function (message, type) {
      showToastImpl(message, type);
    };
    return ui;
  }

  // ---------------------------------------------------------------------------
  // commands — global shortcut registry, single capture-phase keydown listener.
  // Matching rule (by design): fire when ALL modifiers match exactly AND the
  // key matches — no input/editable target filtering; registrations choose
  // shortcuts that don't collide with typing. First registration wins.
  // ---------------------------------------------------------------------------

  var cmdState = null;

  var KEY_ALIASES = {
    esc: 'escape',
    space: ' ',
    spacebar: ' ',
    del: 'delete',
    ins: 'insert',
    ret: 'enter',
    'return': 'enter',
    plus: '+',
    minus: '-',
    up: 'arrowup',
    down: 'arrowdown',
    left: 'arrowleft',
    right: 'arrowright',
  };

  function normKeyName(k) {
    k = String(k).toLowerCase();
    return KEY_ALIASES[k] || k;
  }

  // parses 'Ctrl+Shift+Alt+Key' form; modifiers case-insensitive,
  // key letter case-insensitive (event.key compared lowercased)
  function parseShortcut(str) {
    if (!str || typeof str !== 'string') return null;
    var parts = str.split('+');
    var ctrl = false;
    var shift = false;
    var alt = false;
    var meta = false;
    var key = null;
    for (var i = 0; i < parts.length; i++) {
      var p = parts[i].replace(/^\s+|\s+$/g, '').toLowerCase();
      if (!p) {
        // trailing empty token means the key is literally '+' (e.g. 'Ctrl++')
        if (i === parts.length - 1 && i > 0 && key === null) key = '+';
        continue;
      }
      if (p === 'ctrl' || p === 'control') { ctrl = true; continue; }
      if (p === 'shift') { shift = true; continue; }
      if (p === 'alt' || p === 'option') { alt = true; continue; }
      if (p === 'meta' || p === 'cmd' || p === 'command' || p === 'win' || p === 'super') { meta = true; continue; }
      key = p;
    }
    if (!key) return null;
    return { ctrl: ctrl, shift: shift, alt: alt, meta: meta, key: normKeyName(key) };
  }

  function getCmdState() {
    if (cmdState) return cmdState;
    cmdState = { entries: [] };
    window.addEventListener('keydown', function (ev) {
      var st = cmdState;
      if (!st || !st.entries.length) return;
      var k;
      try { k = normKeyName(ev.key || ''); } catch (_) { return; }
      for (var i = 0; i < st.entries.length; i++) {
        var entry = st.entries[i];
        var s = entry.parsed;
        if (!!ev.ctrlKey !== s.ctrl) continue;
        if (!!ev.shiftKey !== s.shift) continue;
        if (!!ev.altKey !== s.alt) continue;
        if (!!ev.metaKey !== s.meta) continue;
        if (k !== s.key) continue;
        try { ev.preventDefault(); } catch (_) {}
        try { ev.stopPropagation(); } catch (_) {}
        try {
          entry.handler(ev);
        } catch (err) {
          try { console.error('DevinTabAPI command handler error:', err); } catch (_) {}
        }
        return;
      }
    }, true);
    return cmdState;
  }

  function buildCommandsApi() {
    var st = getCmdState();
    return {
      register: function (shortcut, title, handler) {
        var parsed = parseShortcut(shortcut);
        if (!parsed || typeof handler !== 'function') {
          throw new Error('DevinTabAPI commands.register: valid shortcut string and handler required');
        }
        var entry = { parsed: parsed, title: title || '', handler: handler };
        st.entries.push(entry);
        return function () {
          var idx = st.entries.indexOf(entry);
          if (idx !== -1) st.entries.splice(idx, 1);
        };
      },
    };
  }

  // ---------------------------------------------------------------------------
  // session — identity + visibility + session-switch watcher
  // ---------------------------------------------------------------------------

  // ADAPTER: detectSessionMode — empirically-derived heuristic from live
  // recon: composite devinId values start with a mode-ish first segment
  // ('devin-acp/...' observed in the real client). No stronger client-store
  // signal is available to this injected context, so unknown shapes stay local.
  function detectSessionMode(devinId) {
    var id = String(devinId || '');
    if (id.indexOf('devin-acp') === 0) return 'acp';
    if (id.indexOf('devin-cloud') === 0) return 'cloud';
    return 'local';
  }

  // Live recon verified devinId as a composite path such as
  // 'devin-acp/devin-cli/trusted-citizen' whose final segment equals the real
  // sessions.id value in sqlite. Non-composite/unknown shapes pass through
  // unchanged as the safest fallback.
  function extractSessionId(devinId) {
    if (typeof devinId === 'string' && devinId.indexOf('/') !== -1) {
      var parts = devinId.split('/');
      var last = parts[parts.length - 1];
      if (last) return last;
    }
    return devinId;
  }

  // ADAPTER: detectWorkspacePath — no reliable DOM source known yet.
  // Best-effort default null; refine after live recon.
  function detectWorkspacePath(devinId) {
    return null;
  }

  // ADAPTER: detectCurrentSessionId — what identifies the ACTIVE session is
  // client-internals-dependent. Best-effort generic: scan the DOM for elements
  // whose attributes/hrefs embed session ids, then the shell URL. Refine after
  // live recon of the sidebar/session-switcher markup.
  function detectCurrentSessionId() {
    try {
      // 1) element explicitly marked as the current/selected session in a list
      var marked = document.querySelector(
        '[data-session-id][aria-current], [data-session-id][aria-selected="true"], [data-session-id][data-active="true"]'
      );
      if (marked) {
        var v = marked.getAttribute('data-session-id');
        if (v) return v;
      }
      // 2) active element whose href embeds a session-looking path
      var cand = document.querySelector(
        '[aria-current][href*="session"], [aria-selected="true"][href*="session"]'
      );
      if (cand) {
        var m = (cand.getAttribute('href') || '').match(/sessions?\/([A-Za-z0-9_-]{4,})/);
        if (m) return m[1];
      }
      // 3) the shell URL itself (Electron routers often carry it in the hash)
      var href = String(window.location.href || '');
      var m2 = href.match(/sessions?\/([A-Za-z0-9_-]{4,})/) ||
               href.match(/[?&#]session(?:Id)?=([A-Za-z0-9_-]{4,})/);
      if (m2) return m2[1];
    } catch (_) {}
    return null;
  }

  // shared polling watcher: fires registered callbacks when the detected
  // session identity changes. Starts lazily on first registration.
  var switchState = null;

  function getSwitchState() {
    if (switchState) return switchState;
    switchState = { cbs: [], current: detectCurrentSessionId() };
    setInterval(function () {
      var st = switchState;
      if (!st || !st.cbs.length) return;
      var now = detectCurrentSessionId();
      if (now !== st.current) {
        var prev = st.current;
        st.current = now;
        for (var i = 0; i < st.cbs.length; i++) {
          try { st.cbs[i](now, prev); } catch (_) {}
        }
      }
    }, 1000);
    return switchState;
  }

  function buildSessionApi(ctx, el) {
    return {
      id: extractSessionId(ctx.devinId),
      mode: detectSessionMode(ctx.devinId),
      workspacePath: detectWorkspacePath(ctx.devinId),
      onSwitch: function (cb) {
        if (typeof cb !== 'function') {
          throw new Error('DevinTabAPI session.onSwitch: callback required');
        }
        var st = getSwitchState();
        st.cbs.push(cb);
        return function () {
          var idx = st.cbs.indexOf(cb);
          if (idx !== -1) st.cbs.splice(idx, 1);
        };
      },
      onVisibilityChange: function (cb) {
        if (typeof cb !== 'function') {
          throw new Error('DevinTabAPI session.onVisibilityChange: callback required');
        }
        var obs = null;
        try {
          // IntersectionObserver fires once right after observe() with the
          // current state — that is the required initial callback.
          obs = new IntersectionObserver(function (entries) {
            for (var i = 0; i < entries.length; i++) {
              if (entries[i].target === el) {
                try { cb(!!entries[i].isIntersecting); } catch (_) {}
              }
            }
          });
          obs.observe(el);
        } catch (_) {}
        return function () {
          if (obs) { try { obs.disconnect(); } catch (_) {} obs = null; }
        };
      },
    };
  }

  // ---------------------------------------------------------------------------
  // tab — strip decorations (badge / status dot / title override)
  // The tab strip is React-rendered client internals: decorations get wiped on
  // re-render, so a MutationObserver re-applies them promptly and a shared 2s
  // sweep re-discovers the strip node when React replaces it wholesale.
  // ---------------------------------------------------------------------------

  var tabNodeCache = {};
  var tabDecos = [];
  var tabSweepTimer = null;

  function normalizeWs(s) {
    return String(s || '').replace(/\s+/g, ' ').replace(/^\s+|\s+$/g, '');
  }

  function scanTextMatch(title) {
    var t = normalizeWs(title);
    if (!t) return null;
    var scan = function (nodes) {
      for (var i = 0; i < nodes.length && i < 400; i++) {
        var el = nodes[i];
        var txt = normalizeWs(el.textContent);
        if (!txt) continue;
        if (txt === t || txt.indexOf(t) === 0) return el;
        // tab labels are often truncated with an ellipsis: the label is then
        // a PREFIX of the full title rather than the other way round
        if (txt.length >= 3 && t.indexOf(txt) === 0) return el;
      }
      return null;
    };
    try {
      var tabs = document.querySelectorAll('[role="tab"]');
      if (tabs.length) return scan(tabs);
      // fallback: elements whose class/id hint at tab-ness (bounded scan)
      var all = document.querySelectorAll('[role="tablist"] *, [class*="tab"], [id*="tab"]');
      return scan(all);
    } catch (_) {}
    return null;
  }

  // Live-recon strip shape: the visible label is a span carrying
  // min-w-0/flex-1/truncate/text-left inside a flex-1 row, whose parent (two
  // levels up from the span) is the actual tab-strip group node:
  // 'text-text-secondary text-13 group h-[28px] ...'.
  function findVerifiedTabStripNode(title) {
    var t = normalizeWs(title);
    if (!t) return null;
    try {
      var spans = document.querySelectorAll('span');
      for (var i = 0; i < spans.length; i++) {
        var span = spans[i];
        if (normalizeWs(span.textContent) !== t) continue;
        if (!hasAllClasses(span, ['min-w-0', 'flex-1', 'truncate', 'text-left'])) continue;
        if (!isVisibleEl(span)) continue;
        var r = span.getBoundingClientRect();
        if (!(r.top < 120)) continue;
        var row = span.parentNode;
        var group = row && row.parentNode;
        if (!row || !group || group.nodeType !== 1) continue;
        if (!hasAllClasses(row, ['flex', 'flex-1', 'items-center', 'gap-1'])) continue;
        var groupClass = String(group.className || '').replace(/^\s+/, '');
        if (groupClass.indexOf('text-text-secondary text-13 group h-[28px]') !== 0) continue;
        return group;
      }
    } catch (_) {}
    return null;
  }

  // ADAPTER: findOwnTabStripNode — prefer the empirically verified strip DOM
  // above; retain the older attribute/text heuristics as fallbacks for client
  // builds whose strip markup differs. Cached while connected.
  function findOwnTabStripNode(tabType, title) {
    var cached = tabNodeCache[tabType];
    if (cached && cached.isConnected) return cached;
    var node = null;
    if (title) {
      try { node = findVerifiedTabStripNode(title); } catch (_) { node = null; }
    }
    if (!node) {
      try {
        node = document.querySelector(
          '[data-tab-type="' + tabType + '"], [data-tab-id="' + tabType + '"], [data-type="' + tabType + '"]'
        );
      } catch (_) { node = null; }
    }
    if (!node && title) {
      try { node = scanTextMatch(title); } catch (_) { node = null; }
    }
    if (node) tabNodeCache[tabType] = node;
    return node || null;
  }

  var STATUS_COLORS = {
    idle: '#71717a',
    running: '#3b82f6',
    error: '#ef4444',
    done: '#22c55e',
  };

  function applyStatus(d, node) {
    var st = d.statusValue;
    if (!st || !STATUS_COLORS[st]) {
      if (d.statusEl && d.statusEl.parentNode) d.statusEl.parentNode.removeChild(d.statusEl);
      return;
    }
    var el = d.statusEl;
    if (!el) {
      el = document.createElement('span');
      el.className = 'dta-tab-status';
      el.style.cssText =
        'position:absolute;bottom:-3px;left:-3px;width:8px;height:8px;border-radius:4px;' +
        'pointer-events:none;z-index:20;box-sizing:border-box';
      d.statusEl = el;
    }
    var color = STATUS_COLORS[st];
    // style.background reads back serialized (rgb(...)), never the hex we set —
    // track the last applied status ourselves instead of comparing styles
    if (d.statusApplied !== st) {
      el.style.background = color;
      d.statusApplied = st;
    }
    if (el.parentNode !== node) node.appendChild(el);
  }

  // deepest element whose normalized text equals one of the known titles —
  // recurses through children even when ancestors don't match, so injected
  // badge/dot text in ancestors can't break the search
  function deepestTextMatch(el, texts) {
    var found = null;
    var txt = normalizeWs(el.textContent);
    var i;
    for (i = 0; i < texts.length; i++) {
      if (texts[i] && txt === texts[i]) { found = el; break; }
    }
    for (var c = 0; c < el.children.length; c++) {
      var deep = deepestTextMatch(el.children[c], texts);
      if (deep) found = deep;
    }
    return found;
  }

  function applyTitleOverride(d, node) {
    if (!d.titleOverride) return;
    var target = d.titleTarget;
    if (!target || !target.isConnected || !node.contains(target)) {
      target = null;
      try {
        target = deepestTextMatch(node, [normalizeWs(d.titleOverride), normalizeWs(d.title)]);
      } catch (_) { target = null; }
      d.titleTarget = target;
    }
    if (target && target.textContent !== d.titleOverride) {
      target.textContent = d.titleOverride;
    }
  }

  function applyDecorations(d) {
    var node = d.node;
    if (!node || !node.isConnected) return;
    try {
      // badge/dot are absolutely positioned — node must be a positioning context
      if (window.getComputedStyle(node).position === 'static') {
        node.style.position = 'relative';
      }
    } catch (_) {}
    applyStatus(d, node);
    applyTitleOverride(d, node);
  }

  function attachNodeObserver(d) {
    if (d.observer) {
      try { d.observer.disconnect(); } catch (_) {}
      d.observer = null;
    }
    if (!d.node) return;
    try {
      var obs = new MutationObserver(function () { applyDecorations(d); });
      obs.observe(d.node, { childList: true, subtree: true, characterData: true });
      d.observer = obs;
    } catch (_) {}
  }

  function sweepDeco(d) {
    try {
      if (!d.node || !d.node.isConnected) {
        d.node = findOwnTabStripNode(d.tabType, d.title);
        d.titleTarget = null;
        attachNodeObserver(d);
      }
      if (!d.node) return;
      applyDecorations(d);
    } catch (_) {}
  }

  function ensureTabSweep() {
    if (tabSweepTimer) return;
    tabSweepTimer = setInterval(function () {
      for (var i = tabDecos.length - 1; i >= 0; i--) {
        var d = tabDecos[i];
        sweepDeco(d);
        // prune when the tab is gone entirely: mount content disconnected AND
        // no strip node discoverable. (an inactive-but-alive tab keeps its
        // strip node, so decorations survive panel unmounts)
        if (!d.mountEl.isConnected && !(d.node && d.node.isConnected)) {
          if (d.observer) { try { d.observer.disconnect(); } catch (_) {} }
          tabDecos.splice(i, 1);
        }
      }
    }, 2000);
  }

  function buildTabApi(ctx, def, mountEl) {
    var d = {
      tabType: ctx.tabType,
      title: def.title || ctx.tabType,
      mountEl: mountEl,
      node: null,
      statusValue: null,
      titleOverride: null,
      statusEl: null,
      statusApplied: null,
      titleTarget: null,
      observer: null,
    };
    tabDecos.push(d);
    ensureTabSweep();
    sweepDeco(d);
    return {
      setStatus: function (status) {
        d.statusValue = (status === null || status === undefined) ? null : String(status);
        sweepDeco(d);
      },
      setTitle: function (title) {
        var prev = d.titleOverride;
        d.titleOverride = title ? String(title) : null;
        // clearing the override restores the original title best-effort
        if (!d.titleOverride && prev && d.titleTarget && d.titleTarget.isConnected) {
          try { d.titleTarget.textContent = d.title; } catch (_) {}
        }
        sweepDeco(d);
      },
    };
  }

  // ---------------------------------------------------------------------------
  // chat — composer interaction
  // ---------------------------------------------------------------------------

  // ADAPTER: findComposer — live recon identified the session composer as a
  // Slate.js contenteditable DIV carrying the classes 'notranslate' and
  // 'text-text-primary' in the lower part of the session panel. Prefer that
  // exact shape; keep the older generic visible-input scan as a fallback.
  function isSlateComposerEl(el) {
    if (!el || !el.getAttribute) return false;
    var ce = String(el.getAttribute('contenteditable') || '').toLowerCase();
    if (ce !== 'true' && ce !== '' && ce !== 'plaintext-only') return false;
    return hasAllClasses(el, ['notranslate', 'text-text-primary']);
  }

  function findComposer() {
    var cands = [];
    try {
      var all = document.querySelectorAll(
        'textarea, [contenteditable="true"], [contenteditable=""], [contenteditable="plaintext-only"]'
      );
      for (var i = 0; i < all.length; i++) {
        var el = all[i];
        if (!isVisibleEl(el)) continue;
        if (el.closest && el.closest('[data-dta-tab]')) continue;
        var r = el.getBoundingClientRect();
        if (r.top < window.innerHeight * 0.35) continue;
        var score = isSlateComposerEl(el) ? 2 : (el.tagName === 'TEXTAREA' ? 0 : 1);
        cands.push({ el: el, top: r.top, score: score });
      }
    } catch (_) {}
    if (!cands.length) return null;
    cands.sort(function (a, b) {
      if (a.score !== b.score) return b.score - a.score;
      return b.top - a.top;
    });
    return cands[0].el;
  }

  function collapseCaretToEnd(el) {
    var sel = window.getSelection();
    var range = document.createRange();
    range.selectNodeContents(el);
    range.collapse(false);
    sel.removeAllRanges();
    sel.addRange(range);
  }

  // Slate listens to the browser-native beforeinput/input sequence. Synthetic
  // InputEvents and direct DOM text-node edits bypass that pipeline, while the
  // still-supported execCommand('insertText') path is emitted as a real edit
  // and was verified live against the client (insert/delete roundtrip).
  function insertIntoContentEditable(c, text) {
    var ok = false;
    try {
      c.focus();
      collapseCaretToEnd(c);
      ok = document.execCommand('insertText', false, text);
    } catch (_) {
      ok = false;
    }
    return !!ok;
  }

  function insertPromptText(text) {
    var c = findComposer();
    if (!c) return false;
    text = String(text);
    try {
      c.focus();
      var tag = c.tagName;
      if (tag === 'TEXTAREA' || tag === 'INPUT') {
        // React-controlled inputs track value through an own descriptor —
        // the native prototype setter bypasses that tracking so the
        // dispatched input event is picked up as a genuine change.
        var proto = tag === 'TEXTAREA' ? window.HTMLTextAreaElement.prototype : window.HTMLInputElement.prototype;
        var desc = null;
        try { desc = Object.getOwnPropertyDescriptor(proto, 'value'); } catch (_) { desc = null; }
        if (desc && desc.set) {
          desc.set.call(c, text);
        } else {
          c.value = text;
        }
        fireInputEvent(c, text);
        return true;
      }
      // append-at-end semantics: the caret is explicitly collapsed to the end
      // before the native insertion command runs.
      return insertIntoContentEditable(c, text);
    } catch (_) { return false; }
  }

  // ADAPTER: findSendButton — client internals. Best-effort generic: a visible,
  // enabled button whose aria-label/title/text matches send/отправ, searched
  // near the composer first, then document-wide. Refine after live recon.
  function findSendButton(composer) {
    var re = /send|отправ/i;
    var i, j, b;
    var matches = function (el) {
      var label =
        (el.getAttribute('aria-label') || '') + ' ' +
        (el.getAttribute('title') || '') + ' ' +
        (el.textContent || '');
      return re.test(label);
    };
    try {
      var root = composer.closest ? (composer.closest('form') || composer.parentNode) : composer.parentNode;
      for (i = 0; i < 4 && root; i++) {
        var btns = root.querySelectorAll('button, [role="button"]');
        for (j = 0; j < btns.length; j++) {
          b = btns[j];
          if (!isVisibleEl(b) || b.disabled) continue;
          if (matches(b)) return b;
        }
        root = root.parentNode;
      }
      var all = document.querySelectorAll('button[aria-label], button[title]');
      for (i = 0; i < all.length; i++) {
        b = all[i];
        if (!isVisibleEl(b) || b.disabled) continue;
        if (matches(b)) return b;
      }
    } catch (_) {}
    return null;
  }

  function buildChatApi() {
    return {
      insertPrompt: function (text) {
        insertPromptText(text);
      },
      sendMessage: function (text) {
        return new Promise(function (resolve) {
          var ok = false;
          try { ok = insertPromptText(text); } catch (_) { ok = false; }
          if (!ok) { resolve(); return; }
          // give Slate/React a short beat to process the native insertion and
          // reveal the send button (it is absent while the composer is empty)
          setTimeout(function () {
            try {
              var c = findComposer();
              var btn = c ? findSendButton(c) : null;
              if (btn) {
                btn.click();
              } else if (c) {
                // fallback: most composers submit on Enter
                var ev;
                try {
                  ev = new KeyboardEvent('keydown', {
                    key: 'Enter', code: 'Enter', keyCode: 13, which: 13,
                    bubbles: true, cancelable: true,
                  });
                } catch (_) { ev = null; }
                if (ev) {
                  c.dispatchEvent(ev);
                  try {
                    var up = new KeyboardEvent('keyup', {
                      key: 'Enter', code: 'Enter', keyCode: 13, which: 13,
                      bubbles: true, cancelable: true,
                    });
                    c.dispatchEvent(up);
                  } catch (_) {}
                }
              }
            } catch (_) {}
            resolve();
          }, 100);
        });
      },
    };
  }

  // ---------------------------------------------------------------------------
  // context assembly
  // ---------------------------------------------------------------------------

  function attachContextModules(ctx, el, def) {
    try { ctx.chat = buildChatApi(); } catch (_) {}
    try { ctx.tab = buildTabApi(ctx, def, el); } catch (_) {}
    try { ctx.session = buildSessionApi(ctx, el); } catch (_) {}
    try { ctx.ui = buildUiApi(); } catch (_) {}
    try { ctx.rpc = buildRpcApi(ctx); } catch (_) {}
    try { ctx.commands = buildCommandsApi(); } catch (_) {}
  }

  // Universal host component: hook-free, callback-ref mounts plugin DOM imperatively.
  // Cleanup: interval watches isConnected (React ref(null) lifecycle is unreliable
  // because inline ref identity changes across renders).
  function DTA_HOST(props) {
    var tabType = props.tabType;
    var devinId = props.devinId;
    return (0, OR.jsx)('div', {
      className: 'flex h-full min-h-0 w-full flex-1 flex-col overflow-hidden',
      'data-dta-tab': tabType,
      ref: function (el) {
        if (!el || el.__dtaMounted) return;
        el.__dtaMounted = true;
        var api = window.DevinTabAPI;
        var def = api && api.__getDef(tabType);
        if (!def) {
          var msg = document.createElement('div');
          msg.style.cssText = 'padding:24px;font-size:13px;opacity:.7';
          msg.textContent = 'DevinTabAPI: no plugin registered for type ' + tabType;
          el.appendChild(msg);
          return;
        }
        var ctx = {
          sessionId: devinId,
          devinId: devinId,
          tabType: tabType,
          id: def.id,
        };
        attachContextModules(ctx, el, def);
        var cleanup = null;
        try {
          cleanup = def.mount(el, ctx) || null;
        } catch (err) {
          var errBox = document.createElement('div');
          errBox.style.cssText = 'padding:24px;font-size:13px;color:#ef4444';
          errBox.textContent = 'DevinTabAPI mount error: ' + String(err && err.message || err);
          el.appendChild(errBox);
          return;
        }
        if (typeof cleanup !== 'function' && typeof def.unmount === 'function') {
          cleanup = function () { try { def.unmount(el); } catch (_) {} };
        }
        var timer = setInterval(function () {
          if (!el.isConnected) {
            clearInterval(timer);
            if (cleanup) { try { cleanup(); } catch (_) {} }
          }
        }, 1000);
      },
    });
  }

  var iconCache = {};
  function buildIcon(type) {
    if (type in iconCache) return iconCache[type];
    var def = registry[type];
    var el = null;
    // TrustedTypes CSP blocks ALL html parsing (innerHTML, DOMParser, template) —
    // icons are either plain text/emoji or image URLs. Image elements are built
    // via jsx props (no html parsing involved), so CSP does not interfere.
    if (def && def.icon && typeof def.icon === 'string' && def.icon.indexOf('<') === -1) {
      var isImage = /^data:image\//.test(def.icon) || /^https?:\/\//.test(def.icon) || /\.(png|jpe?g|gif|webp|svg)(\?.*)?$/i.test(def.icon);
      try {
        if (isImage) {
          el = (0, OR.jsx)('img', {
            src: def.icon,
            alt: '',
            className: 'inline-flex h-4 w-4 shrink-0 items-center justify-center',
            style: { width: '16px', height: '16px', objectFit: 'contain', display: 'block' },
          });
        } else {
          el = (0, OR.jsx)('span', {
            className: 'inline-flex h-4 w-4 items-center justify-center',
            style: { fontSize: '13px', lineHeight: 1 },
            children: def.icon,
          });
        }
      } catch (_) { el = null; }
    }
    iconCache[type] = el;
    return el;
  }

  // ===========================================================================
  // ==== DTA-SYSTEM-BEGIN — system modules baked into the runtime itself ====
  // ===========================================================================
  // Everything below this marker is part of the runtime image: the dynamic
  // plugin loader and the built-in Tabs Workshop tab. They share the module
  // scope with the transport above (no second connection, no globals beyond
  // the documented window.DevinTabAPI surface).

  // frontTypes — tab types that must lead the "+" menu, in registration order.
  // Consumed by registerSystemTab (live-insert) and __flushKt (lazy-init path).
  var frontTypes = [];

  // reserved-id registrations are rejected in the public registerTab — but system
  // tabs legitimately own those ids, so the internal path lifts the guard exactly
  // for the duration of its own registration call and never for anything else
  var allowReservedRegistration = false;

  // system tabs register FIRST and pin themselves to the head of the menu-type
  // array: direct unshift when the array already exists, priority unshift in
  // __flushKt when the lazy menu init runs afterwards.
  function registerSystemTab(def) {
    var type = typeOf(def.id);
    if (frontTypes.indexOf(type) === -1) frontTypes.push(type);
    allowReservedRegistration = true;
    try {
      window.DevinTabAPI.registerTab(def);
    } finally {
      allowReservedRegistration = false;
    }
    if (window.__dtaKt) {
      var i = window.__dtaKt.indexOf(type);
      if (i > 0) {
        window.__dtaKt.splice(i, 1);
        window.__dtaKt.unshift(type);
      } else if (i === -1) {
        window.__dtaKt.unshift(type);
      }
    }
  }

  function dtaLog() {
    try {
      var args = ['[DevinTab]'];
      for (var i = 0; i < arguments.length; i++) args.push(arguments[i]);
      console.log.apply(console, args);
    } catch (_) {}
  }

  function dtaWarn() {
    try {
      var args = ['[DevinTab]'];
      for (var i = 0; i < arguments.length; i++) args.push(arguments[i]);
      console.warn.apply(console, args);
    } catch (_) {}
  }

  // ---------------------------------------------------------------------------
  // DYNAMIC PLUGIN LOADER
  // ---------------------------------------------------------------------------
  // Flow: after the rpc connection opens, call plugins.listDynamic() on the
  // daemon -> [{id, entry_code, manifest}] -> for every NEW id eval the entry
  // code in the global scope (same capabilities as baked plugins: they
  // self-register through window.DevinTabAPI.registerTab). Then subscribe to
  // the plugins:changed channel; every notification re-pulls the list:
  //   - ids never seen before         -> eval + register
  //   - ids whose code CHANGED        -> re-eval (hot update; see note below)
  //   - ids missing from the list     -> unregisterTab (they vanish from the
  //                                      "+" menu; open tabs are left alone
  //                                      and die on their own)
  //   - ids back after removal with   -> re-register the cached def WITHOUT
  //     unchanged code                  re-evaluating (un-eval is impossible,
  //                                     but the def object is still valid)
  //
  // IDEMPOTENCY: the same (id, code-hash) is never evaluated twice — repeated
  // syncs of an unchanged list are pure no-ops. A re-eval happens ONLY when the
  // code itself changed, which is the hot-update path; module-level side
  // effects of the previous incarnation cannot be undone (accepted, inherent).
  //
  // DEGRADATION: if plugins.listDynamic rejects with a definitive "not there"
  // error (-32601 method not found / -32001 unknown tab backend) the daemon is
  // an old build — the loader disables itself quietly and baked plugins keep
  // working exactly as before. Transient errors (timeout, connection loss)
  // just retry on the next reconnect.
  // ---------------------------------------------------------------------------

  // async-registration attribution: plugins registering types in a setTimeout/
  // promise escape the eval-time registry diff. While a fresh eval is young,
  // registerTab attributes the type to that plugin — zombie cleanup and the
  // vanish path can then actually remove those late types. Imperfect when two
  // plugins eval within one window, but leaks beat ghosts.
  var dynRecentEval = { id: null, until: 0 };
  var dynLoader = {
    evaluated: {},   // id -> code hash of the last successfully evaluated payload
    types: {},       // id -> {type: def} map captured at eval time (for removal/re-register)
    failed: {},      // id -> {hash, at} of the last failed eval — throttled retry, hash change always retries
    enabled: true,   // false after definitive degradation
    syncing: false,  // reentrancy guard: overlapping syncs merge into one
    again: false,
    retryTimer: null, // pending backoff retry after a transient sync failure
    evaluating: {},  // id -> true while a blob-import eval is in flight
  };

  // small string hash (FNV-1a-ish) + length: collision-proof enough for the
  // handful of plugins this loader ever tracks
  function dynHash(s) {
    var h = 0x811c9dc5;
    for (var i = 0; i < s.length; i++) {
      h ^= s.charCodeAt(i);
      h = (h * 0x01000193) >>> 0;
    }
    return s.length + ':' + h.toString(36);
  }

  function dtaLogErr(prefix, err) {
    try { console.warn('[DevinTab] ' + prefix, err); } catch (_) {}
  }

  // capture which registry types an eval'd plugin registered: diff the
  // registry by key presence AND def-object identity around the eval
  function dynSnapshot() {
    var snap = {};
    for (var type in registry) snap[type] = registry[type];
    return snap;
  }

  function dynDiff(before) {
    var out = {};
    for (var type in registry) {
      if (!(type in before) || before[type] !== registry[type]) {
        out[type] = registry[type];
      }
    }
    return out;
  }

  // Execution engine: dynamic import() of a blob: URL. This is the ONLY
  // CSP-clean way to run dynamically delivered code in this page — Trusted
  // Types is enforced for 'script' sinks, so eval of a string throws EvalError
  // and every policy name (even allowlisted ones) fails createPolicy. TT does
  // not apply to module loads, and script-src allows blob:. Verified against
  // the live client. Module semantics come with the territory: each
  // incarnation gets its own scope (no global let/const collisions on hot
  // re-eval — the problem the old IIFE wrapper solved) and strict mode, which
  // plugin authors must tolerate. Async by nature — resolves to {ok, types}
  // after the module body has run.
  function dynEvalPlugin(id, code) {
    var before = dynSnapshot();
    dynRecentEval.id = id;
    dynRecentEval.until = Date.now() + 250;
    var blob = new Blob([
      String(code) +
      '\n//# sourceURL=devin-tab-plugin-' + encodeURIComponent(id) + '.js'
    ], { type: 'text/javascript' });
    var url = URL.createObjectURL(blob);
    return import(url).then(function () {
      try { URL.revokeObjectURL(url); } catch (_) {}
      // fresh attribution window opened at the END of evaluation, so async
      // registrations (timers/promises in module code) land on this plugin —
      // same semantics the synchronous eval used to provide
      dynRecentEval.id = id;
      dynRecentEval.until = Date.now() + 250;
      var diff = dynDiff(before);
      var count = 0;
      for (var k in diff) count++;
      if (!count) {
        dtaWarn('dynamic plugin "' + id + '" evaluated but registered no tab type');
      }
      return { ok: true, types: diff };
    }).catch(function (err) {
      try { URL.revokeObjectURL(url); } catch (_) {}
      dtaLogErr('dynamic plugin "' + id + '" eval failed (isolated, other plugins unaffected):', err);
      return { ok: false, types: {} };
    });
  }

  // Async eval bookkeeping shared by the first-eval and hot-update paths.
  // prevTypes: the previous incarnation's {type: def} map for hot updates,
  // null on first eval. Runs the post-completion sync unconditionally — the
  // payload may have changed mid-flight, and the reentrancy guard merges
  // overlapping syncs anyway.
  function dynRunEval(entry, hash, prevTypes) {
    dynLoader.evaluating[entry.id] = true;
    dynEvalPlugin(entry.id, entry.code).then(function (res) {
      delete dynLoader.evaluating[entry.id];
      if (!res.ok) {
        // failed eval: previous incarnation (if any) stays fully intact,
        // retry throttled or on next code change
        dynLoader.failed[entry.id] = { hash: hash, at: Date.now() };
      } else {
        if (prevTypes) {
          // eval succeeded — the old incarnation dies now: dispose every
          // previous def exactly once (types may share def objects)
          var disposedDefs = [];
          for (var pt in prevTypes) {
            var pd = prevTypes[pt];
            if (pd && disposedDefs.indexOf(pd) === -1) {
              disposedDefs.push(pd);
              dynDisposeDef(pd);
            }
          }
          // zombie cleanup: types the new version no longer registers must
          // leave the menu — otherwise they stay clickable forever
          var fresh = res.types;
          for (var zt in prevTypes) {
            if (!(zt in fresh) && registry[zt] === prevTypes[zt]) {
              try { window.DevinTabAPI.unregisterTab(zt); } catch (_) {}
            }
          }
        }
        dynLoader.evaluated[entry.id] = hash;
        dynLoader.types[entry.id] = res.types;
        delete dynLoader.failed[entry.id];
      }
      dynSync();
    });
  }

  function dynUnregister(id) {
    var types = dynLoader.types[id];
    if (!types) return;
    for (var type in types) {
      // ownership guard: if another plugin (or a re-eval) overwrote this type with a
      // different def object since we captured it, the type is no longer ours to remove —
      // unregistering would silently strip a live plugin's tab out of the menu.
      if (registry[type] !== types[type]) continue;
      dynDisposeDef(types[type]);
      try { window.DevinTabAPI.unregisterTab(type); } catch (_) {}
    }
    // keep dynLoader.types[id] AND the hash: the def objects stay valid, so a
    // plugin reappearing with unchanged code is re-registered without re-eval
  }

  // Optional plugin lifecycle hook: a def may carry dispose() releasing its
  // mount-time side effects (ws subscriptions, intervals, listeners). Called
  // when the incarnation dies — vanish, replacement on hot update, zombie type
  // cleanup. Without it every hot update leaks the old incarnation's effects.
  function dynDisposeDef(def) {
    if (!def || typeof def.dispose !== 'function') return;
    try { def.dispose(); } catch (_) {}
  }

  function dynReregister(id) {
    var types = dynLoader.types[id];
    if (!types) return;
    for (var type in types) {
      var def = types[type];
      if (!def || registry[type]) continue;
      try {
        registry[type] = def;
        if (window.__dtaKt && window.__dtaKt.indexOf(type) === -1) {
          window.__dtaKt.push(type);
        }
        dtaRegistryChanged();
      } catch (_) {}
    }
  }

  // response-shape tolerance: a bare array, or wrapped {plugins|tabs|items:[…]};
  // the code field accepts entry_code (primary contract), code or entry
  function dynNormalizeList(d) {
    var arr = null;
    if (Array.isArray(d)) arr = d;
    else if (d && typeof d === 'object') {
      arr = d.plugins || d.tabs || d.items || null;
    }
    if (!arr) return [];
    var out = [];
    for (var i = 0; i < arr.length; i++) {
      var e = arr[i];
      if (!e || typeof e !== 'object') continue;
      var id = e.id != null ? String(e.id) : null;
      if (!id) continue;
      // tombstone: the daemon knows the plugin but cannot read its entry right
      // now — keep it in the list so sync marks it seen and never unregisters
      // a live tab over a transient read failure
      if (e.error) {
        out.push({ id: id, error: true, manifest: e.manifest || null });
        continue;
      }
      var code = e.entry_code != null ? e.entry_code : (e.code != null ? e.code : e.entry);
      if (typeof code !== 'string' || !code.length) continue;
      out.push({ id: id, code: code, manifest: e.manifest || null });
    }
    return out;
  }

  function dynSync() {
    if (!dynLoader.enabled) return;
    if (dynLoader.syncing) { dynLoader.again = true; return; }
    dynLoader.syncing = true;
    daemonInvoke('plugins.listDynamic').then(function (d) {
      try {
        var list = dynNormalizeList(d);
        var seen = {};
        var i, entry, hash;
        for (i = 0; i < list.length; i++) {
          entry = list[i];
          seen[entry.id] = true;
          if (entry.error) {
            // tombstone: transiently unreadable on the daemon side — seen (so the
            // vanish-cleanup never unregisters it) but untouched in every other way;
            // the previously evaluated incarnation keeps running
            continue;
          }
          hash = dynHash(entry.code);
          var failedRec = dynLoader.failed[entry.id];
          if (failedRec && failedRec.hash === hash && (Date.now() - failedRec.at) < 30000) {
            continue; // same broken payload, throttled — retry after 30s or on code change
          }
          if (!(entry.id in dynLoader.evaluated)) {
            // never evaluated in this runtime session: eval + capture types.
            // evaluated is written ONLY on success — a transient failure must not
            // brick the plugin until restart; the next sync retries it.
            // The evaluating guard keeps overlapping syncs from double-evaluating
            // while the blob import is in flight; bookkeeping lives in dynRunEval.
            if (!dynLoader.evaluating[entry.id]) {
              dynRunEval(entry, hash, null);
            }
          } else if (dynLoader.evaluated[entry.id] !== hash) {
            // hot update: same id, changed code — the ONLY re-eval path
            if (!dynLoader.evaluating[entry.id]) {
              dtaLog('dynamic plugin "' + entry.id + '" code changed, hot re-evaluating');
              dynRunEval(entry, hash, dynLoader.types[entry.id] || {});
            }
          } else {
            // unchanged: ensure it is actually registered — covers the
            // removed-then-restored case without any re-eval
            dynReregister(entry.id);
          }
        }
        // ids that vanished from the daemon list leave the type registry
        for (var id in dynLoader.evaluated) {
          if (!seen[id] && dynLoader.types[id]) {
            // skip ids never successfully attributed — nothing to remove
            var has = false;
            for (var t in dynLoader.types[id]) { has = true; break; }
            if (has) {
              dtaLog('dynamic plugin "' + id + '" removed, unregistering');
              dynUnregister(id);
            }
          }
        }
      } catch (err) {
        dtaLogErr('dynamic plugin sync error:', err);
      }
      dynLoader.syncing = false;
      if (dynLoader.again) {
        dynLoader.again = false;
        dynSync();
      }
    }).catch(function (err) {
      dynLoader.syncing = false;
      var code = err && err.code;
      if (code === -32601 || code === -32001) {
        // definitive absence — old daemon build. Quiet degradation: dynamic
        // loading turns off, baked plugins are unaffected.
        dynLoader.enabled = false;
        dynLoader.again = false; // loader is off for good — the stale flag must not outlive it
        try { console.debug('[DevinTab] dynamic plugin loading unavailable on this daemon, disabled'); } catch (_) {}
        return;
      }
      // transient failure (timeout/connection lost): the open-hook re-runs
      // the sync after the next successful reconnect. If a change arrived
      // mid-flight, the results we never got are already stale — re-run once
      // with backoff instead of leaving `again` stuck forever. The backoff
      // timer keeps a persistently failing daemon from causing a retry storm.
      if (dynLoader.again) {
        dynLoader.again = false;
        if (!dynLoader.retryTimer) {
          dynLoader.retryTimer = setTimeout(function () {
            dynLoader.retryTimer = null;
            dynSync();
          }, 2000);
        }
      }
    });
  }

  var dynInitDone = false;
  function initDynamicLoader() {
    if (dynInitDone) return;
    dynInitDone = true;
    var st = getRpcState();
    // resync on every (re)connect — covers the first connect, daemon restarts
    // and daemon UPGRADES (a runtime already degraded stays off, by design)
    if (st.openHooks) {
      st.openHooks.push(function () {
        if (!dynLoader.enabled) return;
        dynSync();
      });
    }
    // push-channel subscription: plugins:changed -> re-pull the list.
    // FRONT B CONTRACT: the push is expected as (tab 'plugins', channel
    // 'plugins:changed'); the 'workshop' twin subscription is a cheap hedge
    // against the daemon emitting it under its own service tab instead.
    try { daemonSubscribe('plugins', 'plugins:changed', function () { dynSync(); }); } catch (_) {}
    try { daemonSubscribe('workshop', 'plugins:changed', function () { dynSync(); }); } catch (_) {}
    // belt-and-suspenders first sync: if the socket is already open the
    // open-hook never fires for it, and a queued invoke flushes anyway
    dynSync();
  }

  // ---------------------------------------------------------------------------
  // BUILT-IN SYSTEM TAB: Tabs Workshop (id: dta_workshop)
  // ---------------------------------------------------------------------------
  // Installed: rows from workshop.listInstalled — name, version, backend
  //   status, enable toggle (workshop.toggle), logs button (workshop.logs
  //   when the daemon implements it, 'coming soon' otherwise), uninstall
  //   with confirmation (workshop.uninstall).
  // Discover: GitHub Search API topic:devin-tab (CORS open) — cards with
  //   Install, or Update when the installed version is older.
  // install contract: workshop.install receives BOTH candidate URLs — the
  //   release-asset guess (releaseUrl) and the source zipball (zipballUrl) —
  //   and the DAEMON decides which one is real (front B contract). Documented
  //   here: releaseUrl = github.com/<repo>/releases/latest/download/<name>.zip
  //   is only a guess; repos without such a release asset must fall back to
  //   zipballUrl = api.github.com/repos/<repo>/zipball. The frontend never
  //   probes (avoids a wasted 404 roundtrip through the client CSP context).
  // All workshop.* invokes use the daemon-level envelope (tab='workshop').
  // ---------------------------------------------------------------------------

  var WS_I18N = {
    en: {
      flag: '🇬🇧', langTitle: 'Switch to Russian',
      installed: 'Installed', discover: 'Discover',
      retry: 'retry', loading: 'loading…',
      daemonDeadTitle: 'Daemon unavailable',
      daemonDeadText: 'daemon unavailable — run ',
      noDaemonConnection: 'No connection to the daemon',
      emptyInstalled: 'No plugins installed yet — check the Discover tab',
      running: 'running', stopped: 'stopped', notConfigured: 'not configured',
      enabled: 'enabled', disabled: 'disabled',
      uninstall: 'Uninstall', confirmUninstall: 'Remove {name}? This deletes the plugin directory.',
      confirmYes: 'Yes, remove', confirmNo: 'Cancel',
      logs: 'Logs', logsComingSoon: 'log viewer — coming soon',
      logsEmpty: '(no log output captured)', close: 'close',
      install: 'Install', update: 'Update', installed2: 'Installed',
      installing: 'installing…', working: 'working…',
      searchError: 'GitHub search failed', noResults: 'No repositories found for topic:devin-tab',
      refresh: 'refresh', version: 'v{v}', by: 'by {author}',
      actionFailed: 'action failed: {msg}',
    },
    ru: {
      flag: '🇷🇺', langTitle: 'Переключить на английский',
      installed: 'Установленные', discover: 'Каталог',
      retry: 'повторить', loading: 'загрузка…',
      daemonDeadTitle: 'Демон недоступен',
      daemonDeadText: 'демон недоступен — запустите ',
      noDaemonConnection: 'Нет связи с демоном',
      emptyInstalled: 'Плагины не установлены — загляните в каталог',
      running: 'запущен', stopped: 'остановлен', notConfigured: 'не настроен',
      enabled: 'включён', disabled: 'выключен',
      uninstall: 'Удалить', confirmUninstall: 'Удалить {name}? Каталог плагина будет стёрт.',
      confirmYes: 'Да, удалить', confirmNo: 'Отмена',
      logs: 'Логи', logsComingSoon: 'просмотр логов — скоро будет',
      logsEmpty: '(логов нет)', close: 'закрыть',
      install: 'Установить', update: 'Обновить', installed2: 'Установлено',
      installing: 'установка…', working: 'работаю…',
      searchError: 'Ошибка поиска на GitHub', noResults: 'Ничего не найдено по topic:devin-tab',
      refresh: 'обновить', version: 'v{v}', by: 'от {author}',
      actionFailed: 'действие не удалось: {msg}',
    },
  };

  var WS_LANG_KEY = 'dta-workshop-lang';
  var wsLang = (function () {
    try {
      var v = window.localStorage && window.localStorage.getItem(WS_LANG_KEY);
      if (v === 'ru' || v === 'en') return v;
    } catch (_) {}
    return 'en';
  })();

  function wsT(key, vars) {
    var s = (WS_I18N[wsLang] && WS_I18N[wsLang][key]);
    if (s == null) s = WS_I18N.en[key];
    if (s == null) return key;
    if (vars) {
      for (var k in vars) s = s.split('{' + k + '}').join(String(vars[k]));
    }
    return s;
  }

  // tiny DOM builder — same shape as the subagents-tab reference: createElement
  // + textContent only, never innerHTML (TrustedTypes CSP forbids it)
  function wsH(tag, css, kids, attrs) {
    var el = document.createElement(tag);
    if (css) el.style.cssText = css;
    if (attrs) {
      for (var k in attrs) {
        if (k === 'class') el.className = attrs[k];
        else el.setAttribute(k, attrs[k]);
      }
    }
    if (kids != null) {
      if (!Array.isArray(kids)) kids = [kids];
      for (var i = 0; i < kids.length; i++) {
        var kid = kids[i];
        if (kid == null) continue;
        el.appendChild(typeof kid === 'string' || typeof kid === 'number'
          ? document.createTextNode(String(kid))
          : kid);
      }
    }
    return el;
  }

  var WS_THEMES = {
    dark: {
      fg: 'var(--vscode-foreground, #d4d4d4)',
      bg: 'var(--vscode-editor-background, #1e1e1e)',
      muted: 'var(--vscode-descriptionForeground, #9ca3af)',
      border: 'var(--vscode-panel-border, rgba(255,255,255,.12))',
      card: 'var(--vscode-editorWidget-background, rgba(255,255,255,.04))',
      card2: 'var(--vscode-textCodeBlock-background, rgba(0,0,0,.25))',
      hover: 'rgba(255,255,255,.07)',
      accent: 'var(--vscode-textLink-foreground, #4da6ff)',
      ok: 'var(--vscode-testing-iconPassed, #22c55e)',
      err: 'var(--vscode-errorForeground, #f87171)',
      warn: 'var(--vscode-editorWarning-foreground, #eab308)',
    },
    light: {
      fg: 'var(--vscode-foreground, #1f2937)',
      bg: 'var(--vscode-editor-background, #ffffff)',
      muted: 'var(--vscode-descriptionForeground, #6b7280)',
      border: 'var(--vscode-panel-border, rgba(0,0,0,.14))',
      card: 'var(--vscode-editorWidget-background, rgba(0,0,0,.03))',
      card2: 'var(--vscode-textCodeBlock-background, rgba(0,0,0,.05))',
      hover: 'rgba(0,0,0,.05)',
      accent: 'var(--vscode-textLink-foreground, #2563eb)',
      ok: 'var(--vscode-testing-iconPassed, #16a34a)',
      err: 'var(--vscode-errorForeground, #dc2626)',
      warn: 'var(--vscode-editorWarning-foreground, #ca8a04)',
    },
  };

  function wsApplyTheme(root, forced) {
    var name = (forced === 'light' || forced === 'dark') ? forced : 'dark';
    var theme = WS_THEMES[name] || WS_THEMES.dark;
    root.className = 'dta-ws-root ' + (name === 'light' ? 'dta-theme-light' : 'dta-theme-dark');
    for (var k in theme) root.style.setProperty('--dta-' + k, theme[k]);
  }

  // defensive normalization of one listInstalled row. Expected shape per the
  // front B contract: {id, title?, version?, enabled?, backend?} where backend
  // is a status string ('running'/'stopped'/null) or an object carrying one.
  function wsNormalizeInstalled(d) {
    var arr = null;
    if (Array.isArray(d)) arr = d;
    else if (d && typeof d === 'object') arr = d.plugins || d.tabs || d.items || d.installed || null;
    if (!arr) return [];
    var out = [];
    for (var i = 0; i < arr.length; i++) {
      var r = arr[i];
      if (!r || typeof r !== 'object' || r.id == null) continue;
      var backend = r.backend;
      var bstatus = null;
      if (typeof backend === 'string') bstatus = backend;
      else if (backend && typeof backend === 'object') {
        if (backend.configured === false) bstatus = 'not configured';
        else if (typeof backend.running === 'boolean') bstatus = backend.running ? 'running' : 'stopped';
        else bstatus = backend.status || backend.state || null;
      }
      else if (r.backendStatus != null) bstatus = r.backendStatus;
      else if (r.backend_status != null) bstatus = r.backend_status;
      else if (r.status != null) bstatus = r.status;
      // normalize to the three documented values; snake_case tolerated.
      // unknown/absent shapes degrade by backend presence: a plugin WITH a
      // backend section that isn't running is stopped, without one it's
      // 'not configured'.
      if (bstatus === 'not_configured') bstatus = 'not configured';
      if (bstatus !== 'running' && bstatus !== 'stopped' && bstatus !== 'not configured') {
        var hasBackend = !!(backend || r.hasBackend);
        if (r.backend === null || r.hasBackend === false) hasBackend = false;
        bstatus = hasBackend ? 'stopped' : 'not configured';
      }
      out.push({
        id: String(r.id),
        title: r.title != null ? String(r.title) : String(r.id),
        version: r.version != null ? String(r.version) : null,
        enabled: r.enabled !== false,
        backend: bstatus,
        repo: r.repo != null ? String(r.repo) : (r.repository != null ? String(r.repository) : null),
      });
    }
    out.sort(function (a, b) { return a.title < b.title ? -1 : (a.title > b.title ? 1 : 0); });
    return out;
  }

  // semver-ish compare: returns >0 when a is newer than b. Non-numeric tails
  // are tolerated; missing pieces count as zero. Not a full semver impl —
  // equal-length numeric dotted versions are the 99% case for these plugins.
  function wsVersionCmp(a, b) {
    var pa = String(a || '').replace(/^v/i, '').split('.');
    var pb = String(b || '').replace(/^v/i, '').split('.');
    var n = Math.max(pa.length, pb.length);
    for (var i = 0; i < n; i++) {
      var xa = parseInt(pa[i] || '0', 10); if (isNaN(xa)) xa = 0;
      var xb = parseInt(pb[i] || '0', 10); if (isNaN(xb)) xb = 0;
      if (xa !== xb) return xa - xb;
    }
    return 0;
  }

  // match an installed row to a GitHub repo full name ('owner/name'):
  // 1. daemon-recorded repo field (exact, case-insensitive) — primary contract
  // 2. installed id equals the repo name part (the common plugin layout)
  function wsMatchInstalled(row, fullName) {
    if (!row) return false;
    var fn = String(fullName || '').toLowerCase();
    if (!fn) return false;
    if (row.repo && row.repo.toLowerCase() === fn) return true;
    var namePart = fn.split('/')[1] || '';
    if (namePart && row.id.toLowerCase() === namePart) return true;
    if (row.id.toLowerCase() === fn) return true;
    return false;
  }

  function workshopMount(container, context) {
    context = context || {};
    var sdkUi = context.ui || null;
    var dead = false;
    var timers = [];
    var unsubs = [];

    // timeouts self-remove from the tracking array once fired — otherwise every
    // retry/refresh cycle leaves a dead handle in `timers` forever and the array
    // grows without bound for as long as the workshop tab lives
    function trackTimer(fn, ms) {
      var h = setTimeout(function () {
        var idx = timers.indexOf(h);
        if (idx !== -1) timers.splice(idx, 1);
        fn();
      }, ms);
      timers.push(h);
      return h;
    }

    var state = {
      tab: 'installed',       // 'installed' | 'discover'
      installed: [],
      daemonDead: false,
      error: null,            // last action error line (rendered inline, no toasts)
      busy: {},               // id -> true while an action is in flight
      confirmId: null,        // uninstall confirmation target
      logsId: null,           // logs panel target
      logsLines: null,        // null = not loaded / 'coming soon' flag
      logsComingSoon: false,
      gh: { loading: false, error: null, items: null },
      upstreamVersions: {},   // full_name -> version fetched from raw manifest
    };

    // ---- shadow DOM host: style isolation, everything inside is ours ----
    var shadow = container;
    try {
      if (container.attachShadow) {
        shadow = container.attachShadow({ mode: 'open' });
      }
    } catch (_) {
      shadow = container; // ancient host fallback: render into light DOM
    }

    var root = wsH('div',
      'height:100%;width:100%;min-height:0;display:flex;flex-direction:column;' +
      'font-size:13px;line-height:1.5;color:var(--dta-fg);background:var(--dta-bg);overflow:hidden');
    function sdkTheme() {
      var t = sdkUi && sdkUi.theme;
      return (t === 'light' || t === 'dark') ? t : null;
    }
    function reapplyTheme() { if (!dead) wsApplyTheme(root, sdkTheme()); }
    wsApplyTheme(root, sdkTheme());
    shadow.appendChild(root);

    if (sdkUi && typeof sdkUi.onThemeChange === 'function') {
      try {
        var unTheme = sdkUi.onThemeChange(function () { reapplyTheme(); });
        if (typeof unTheme === 'function') unsubs.push(unTheme);
      } catch (_) {}
    }

    // ---------- daemon rpc (daemon-level methods, same transport) ----------
    function invoke(method, params) {
      return new Promise(function (resolve, reject) {
        var p;
        try { p = daemonInvoke(method, params); } catch (e) { reject(e); return; }
        if (!p || typeof p.then !== 'function') { reject(new Error('invoke returned no promise')); return; }
        p.then(resolve, reject);
      });
    }

    // self-healing retry: while the daemon is unreachable keep probing quietly
    // in the background — a transient startup race must never need the button
    var retryArmed = false;
    function armAutoRetry() {
      if (retryArmed || dead) return;
      retryArmed = true;
      trackTimer(function () {
        retryArmed = false;
        if (dead || !state.daemonDead) return;
        loadInstalled(true);
      }, 3000);
    }

    function loadInstalled(quiet) {
      invoke('workshop.listInstalled').then(function (d) {
        state.daemonDead = false;
        state.installed = wsNormalizeInstalled(d);
        render();
      }).catch(function (err) {
        var code = err && err.code;
        if (code === -32601 || code === -32001) {
          // old daemon without the workshop service: indistinguishable from a
          // dead daemon for this tab's purposes — same degraded screen
          state.daemonDead = true;
        } else {
          state.daemonDead = true;
        }
        if (!quiet) state.error = null;
        render();
        armAutoRetry();
      });
    }

    function refreshSoon() {
      // after mutating actions give the daemon a beat to settle backend state,
      // then re-pull — the plugins:changed subscription covers it too
      trackTimer(function () { if (!dead) loadInstalled(true); }, 600);
    }

    function doToggle(row) {
      if (state.busy[row.id]) return;
      state.busy[row.id] = true;
      state.error = null;
      render();
      invoke('workshop.toggle', { id: row.id, enabled: !row.enabled }).then(function () {
        delete state.busy[row.id];
        loadInstalled(true);
      }).catch(function (err) {
        delete state.busy[row.id];
        state.error = wsT('actionFailed', { msg: (err && err.message) || 'rpc' });
        render();
      });
    }

    function doUninstall(row) {
      if (state.busy[row.id]) return;
      state.busy[row.id] = true;
      state.confirmId = null;
      state.error = null;
      render();
      invoke('workshop.uninstall', { id: row.id }).then(function () {
        delete state.busy[row.id];
        loadInstalled(true);
      }).catch(function (err) {
        delete state.busy[row.id];
        state.error = wsT('actionFailed', { msg: (err && err.message) || 'rpc' });
        render();
      });
    }

    function doLogs(row) {
      if (state.logsId === row.id) {
        state.logsId = null; // collapse on second click
        render();
        return;
      }
      state.logsId = row.id;
      state.logsLines = null;
      state.logsComingSoon = false;
      render();
      // CONTRACT ASSUMPTION: workshop.logs({id}) -> {lines|text} — a future
      // daemon method. Any error (incl. method-not-found) degrades to the
      // 'coming soon' stub exactly once per open panel.
      invoke('workshop.logs', { id: row.id }).then(function (d) {
        if (state.logsId !== row.id) return;
        var text = null;
        if (typeof d === 'string') text = d;
        else if (d && typeof d.text === 'string') text = d.text;
        else if (d && Array.isArray(d.lines)) text = d.lines.join('\n');
        if (text == null) {
          state.logsComingSoon = true;
        } else {
          state.logsLines = text;
        }
        render();
      }).catch(function () {
        if (state.logsId !== row.id) return;
        state.logsComingSoon = true;
        render();
      });
    }

    // releaseUrl is a GUESS at the conventional release asset name; the daemon
    // tries it first and falls back to zipballUrl when the asset is absent
    // (front B contract — the frontend passes both, never probes).
    function installUrls(fullName) {
      var namePart = fullName.split('/')[1] || fullName;
      return {
        releaseUrl: 'https://github.com/' + fullName + '/releases/latest/download/' + namePart + '.zip',
        zipballUrl: 'https://api.github.com/repos/' + fullName + '/zipball',
      };
    }

    function doInstall(repo) {
      if (state.busy[repo]) return;
      state.busy[repo] = true;
      state.error = null;
      render();
      var urls = installUrls(repo);
      invoke('workshop.install', {
        repo: repo,
        releaseUrl: urls.releaseUrl,
        zipballUrl: urls.zipballUrl,
      }).then(function () {
        delete state.busy[repo];
        loadInstalled(true);
        refreshSoon();
      }).catch(function (err) {
        delete state.busy[repo];
        state.error = wsT('actionFailed', { msg: (err && err.message) || 'rpc' });
        render();
      });
    }

    // ---------- discover: GitHub search ----------
    // module-level cache: workshop state is per-mount, so without this every
    // reopen of the tab re-hit the search API and burned the unauthenticated
    // rate limit. 5 minute TTL; manual refresh forces a refetch.
    var ghSearchCache = { at: 0, items: null };
    function loadDiscover(force) {
      if (state.gh.loading) return;
      if (state.gh.items && !force) return;
      if (!force && ghSearchCache.items && (Date.now() - ghSearchCache.at) < 300000) {
        state.gh.items = ghSearchCache.items;
        return;
      }
      state.gh.loading = true;
      state.gh.error = null;
      render();
      fetch('https://api.github.com/search/repositories?q=topic:devin-tab&sort=stars', {
        headers: { 'Accept': 'application/vnd.github+json' },
      }).then(function (resp) {
        if (!resp.ok) throw new Error('http ' + resp.status);
        return resp.json();
      }).then(function (data) {
        state.gh.loading = false;
        state.gh.items = (data && data.items) || [];
        ghSearchCache.at = Date.now();
        ghSearchCache.items = state.gh.items;
        render();
        // for already-installed repos fetch the upstream manifest version in
        // the background — the Update button needs the comparison. Only those
        // few, never the whole page (rate-limit kindness).
        var items = state.gh.items || [];
        for (var i = 0; i < items.length; i++) {
          (function (repo) {
            var inst = findInstalled(repo.full_name);
            if (!inst) return;
            fetchUpstreamVersion(repo.full_name);
          })(items[i]);
        }
      }).catch(function (err) {
        state.gh.loading = false;
        state.gh.error = (err && err.message) || 'fetch failed';
        render();
      });
    }

    function fetchUpstreamVersion(fullName) {
      if (state.upstreamVersions[fullName] !== undefined) return;
      state.upstreamVersions[fullName] = null; // guard against parallel fetches
      fetch('https://raw.githubusercontent.com/' + fullName + '/HEAD/devin-tab.json')
        .then(function (resp) {
          if (!resp.ok) throw new Error('http ' + resp.status);
          return resp.json();
        })
        .then(function (m) {
          if (m && m.version != null) {
            state.upstreamVersions[fullName] = String(m.version);
            if (!dead) render();
          }
        })
        .catch(function () { /* no manifest reachable — update falls back to fail-open */ });
    }

    function findInstalled(fullName) {
      for (var i = 0; i < state.installed.length; i++) {
        if (wsMatchInstalled(state.installed[i], fullName)) return state.installed[i];
      }
      return null;
    }

    // ---------- push subscription: plugins:changed -> refresh installed ----
    function ensureSubscription() {
      // rpc.subscribe exists per tab context, but the daemon-level channels
      // need explicit service tab ids — use the internal transport directly
      try {
        var un1 = daemonSubscribe('plugins', 'plugins:changed', function () {
          if (!dead) loadInstalled(true);
        });
        if (typeof un1 === 'function') unsubs.push(un1);
      } catch (_) {}
      try {
        var un2 = daemonSubscribe('workshop', 'plugins:changed', function () {
          if (!dead) loadInstalled(true);
        });
        if (typeof un2 === 'function') unsubs.push(un2);
      } catch (_) {}
    }

    // ---------- rendering ----------
    function clearRoot() {
      while (root.firstChild) root.removeChild(root.firstChild);
    }

    function btn(css, label, title) {
      var b = wsH('button',
        'cursor:pointer;border:1px solid var(--dta-border);border-radius:5px;padding:1px 8px;' +
        'font-size:11px;background:transparent;color:var(--dta-fg);' + (css || ''), label,
        title ? { title: title } : null);
      b.addEventListener('mouseenter', function () { b.style.background = 'var(--dta-hover)'; });
      b.addEventListener('mouseleave', function () { b.style.background = 'transparent'; });
      return b;
    }

    function renderDaemonDead() {
      var retry = btn('margin-top:12px;padding:3px 12px;font-size:12px', wsT('retry'));
      retry.addEventListener('click', function () {
        state.daemonDead = false;
        clearRoot();
        root.appendChild(wsH('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)', wsT('loading')));
        loadInstalled();
      });
      return wsH('div', 'display:flex;flex:1;align-items:center;justify-content:center;padding:24px;font-size:13px;color:var(--dta-muted)',
        wsH('div', 'max-width:420px;text-align:center', [
          wsH('div', 'font-weight:600;margin-bottom:8px;color:var(--dta-fg)', wsT('daemonDeadTitle')),
          wsH('div', null, [
            wsT('daemonDeadText'),
            wsH('span', 'font-family:monospace;font-size:12px;color:var(--dta-accent)', 'devin-tab-cli daemon'),
          ]),
          retry,
        ]));
    }

    function renderHeader() {
      var flag = btn('padding:0 6px;font-size:14px;line-height:1.5', wsT('flag'), wsT('langTitle'));
      flag.addEventListener('click', function () {
        wsLang = wsLang === 'en' ? 'ru' : 'en';
        try { window.localStorage && window.localStorage.setItem(WS_LANG_KEY, wsLang); } catch (_) {}
        render();
      });
      function tabBtn(key, label) {
        var active = state.tab === key;
        var b = wsH('button',
          'cursor:pointer;border:none;border-bottom:2px solid ' + (active ? 'var(--dta-accent)' : 'transparent') +
          ';padding:4px 10px;font-size:12px;font-weight:' + (active ? '600' : '400') +
          ';background:transparent;color:' + (active ? 'var(--dta-fg)' : 'var(--dta-muted)'), label);
        b.addEventListener('click', function () {
          if (state.tab === key) return;
          state.tab = key;
          if (key === 'discover') loadDiscover(false);
          render();
        });
        return b;
      }
      return wsH('div',
        'flex:none;display:flex;align-items:center;gap:6px;padding:6px 12px;border-bottom:1px solid var(--dta-border)', [
        flag,
        tabBtn('installed', wsT('installed')),
        tabBtn('discover', wsT('discover')),
        wsH('div', 'flex:1;min-width:0'),
        state.error ? wsH('div', 'flex:none;font-size:11px;color:var(--dta-err);max-width:50%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap', state.error) : null,
      ]);
    }

    function statusBadge(row) {
      var map = { running: 'var(--dta-ok)', stopped: 'var(--dta-muted)', 'not configured': 'var(--dta-warn)' };
      var labelKey = row.backend === 'running' ? 'running' : (row.backend === 'stopped' ? 'stopped' : 'notConfigured');
      return wsH('span', 'font-size:10px;color:' + (map[row.backend] || 'var(--dta-muted)') + ';white-space:nowrap',
        '● ' + wsT(labelKey));
    }

    // toggle switch: pure DOM, checkbox-free (full control of the look)
    function toggleSwitch(row) {
      var on = row.enabled;
      var track = wsH('div',
        'position:relative;width:28px;height:16px;border-radius:8px;flex:none;cursor:pointer;' +
        'background:' + (on ? 'var(--dta-accent)' : 'var(--dta-card2)') +
        ';border:1px solid var(--dta-border);transition:background .15s',
        wsH('div',
          'position:absolute;top:1px;' + (on ? 'right:1px' : 'left:1px') + ';width:12px;height:12px;' +
          'border-radius:50%;background:var(--dta-fg);transition:left .15s,right .15s'),
        { title: on ? wsT('enabled') : wsT('disabled'), role: 'switch', 'aria-checked': on ? 'true' : 'false', tabindex: '0' });
      function flip(ev) {
        if (ev && ev.stopPropagation) ev.stopPropagation();
        doToggle(row);
      }
      track.addEventListener('click', flip);
      track.addEventListener('keydown', function (ev) {
        if (ev && (ev.key === 'Enter' || ev.key === ' ')) {
          try { ev.preventDefault(); } catch (_) {}
          flip(ev);
        }
      });
      return track;
    }

    function logsPanel(row) {
      var body;
      if (state.logsComingSoon) {
        body = wsH('div', 'padding:8px;font-size:11px;font-style:italic;color:var(--dta-muted)', wsT('logsComingSoon'));
      } else if (state.logsLines == null) {
        body = wsH('div', 'padding:8px;font-size:11px;color:var(--dta-muted)', wsT('loading'));
      } else if (!state.logsLines) {
        body = wsH('div', 'padding:8px;font-size:11px;font-style:italic;color:var(--dta-muted)', wsT('logsEmpty'));
      } else {
        body = wsH('pre', 'margin:0;padding:8px;max-height:180px;overflow-y:auto;background:var(--dta-card2);' +
          'border-radius:6px;font-family:monospace;font-size:11px;line-height:1.45;white-space:pre-wrap;' +
          'word-break:break-word;color:var(--dta-fg)', state.logsLines);
      }
      return wsH('div', 'margin-top:8px;border-top:1px solid var(--dta-border);padding-top:6px', [body]);
    }

    function installedCard(row) {
      var kids = [];
      var headKids = [
        toggleSwitch(row),
        wsH('span', 'font-weight:600;font-size:13px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1;min-width:0', row.title),
        row.version ? wsH('span', 'flex:none;font-size:11px;color:var(--dta-muted)', wsT('version', { v: row.version })) : null,
        statusBadge(row),
      ];
      kids.push(wsH('div', 'display:flex;align-items:center;gap:8px;min-width:0', headKids));
      kids.push(wsH('div', 'font-size:11px;color:var(--dta-muted);margin-top:3px', row.id));

      var btns = [];
      var logsB = btn(null, wsT('logs'));
      logsB.addEventListener('click', function (ev) {
        if (ev && ev.stopPropagation) ev.stopPropagation();
        doLogs(row);
      });
      btns.push(logsB);
      if (state.busy[row.id]) {
        btns.push(wsH('span', 'font-size:11px;color:var(--dta-muted);align-self:center', wsT('working')));
      } else if (state.confirmId === row.id) {
        var yes = btn('color:var(--dta-err);border-color:var(--dta-err)', wsT('confirmYes'));
        yes.addEventListener('click', function () { doUninstall(row); });
        var no = btn(null, wsT('confirmNo'));
        no.addEventListener('click', function () { state.confirmId = null; render(); });
        btns.push(yes);
        btns.push(no);
      } else {
        var un = btn(null, wsT('uninstall'));
        un.addEventListener('click', function () {
          state.confirmId = row.id;
          render();
        });
        btns.push(un);
      }
      kids.push(wsH('div', 'display:flex;gap:6px;justify-content:flex-end;margin-top:8px', btns));

      if (state.confirmId === row.id) {
        kids.push(wsH('div', 'margin-top:6px;font-size:11px;color:var(--dta-warn)', wsT('confirmUninstall', { name: row.title })));
      }
      if (state.logsId === row.id) {
        kids.push(logsPanel(row));
      }
      return wsH('div',
        'border:1px solid var(--dta-border);border-radius:8px;padding:10px 12px;margin-bottom:8px;background:var(--dta-card)', kids);
    }

    function renderInstalled() {
      var box = wsH('div', 'flex:1;min-height:0;overflow-y:auto;padding:12px');
      if (!state.installed.length) {
        box.appendChild(wsH('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)',
          state.daemonDead ? wsT('noDaemonConnection') : wsT('emptyInstalled')));
      } else {
        for (var i = 0; i < state.installed.length; i++) {
          box.appendChild(installedCard(state.installed[i]));
        }
      }
      return box;
    }

    function discoverCard(repo) {
      var fullName = repo.full_name || '';
      var desc = repo.description || '';
      var stars = repo.stargazers_count != null ? repo.stargazers_count : 0;
      var author = (repo.owner && repo.owner.login) || '';
      var inst = findInstalled(fullName);

      var action;
      if (state.busy[fullName]) {
        action = wsH('span', 'flex:none;font-size:11px;color:var(--dta-muted)', wsT('installing'));
      } else if (!inst) {
        action = btn('color:var(--dta-accent)', wsT('install'));
        action.addEventListener('click', function () { doInstall(fullName); });
      } else {
        // installed: Update when the upstream manifest version is demonstrably
        // newer. When the upstream version is unknown (manifest unreachable)
        // fail open — a same-version reinstall is harmless; when equal, the
        // button is a disabled state marker.
        var upstream = state.upstreamVersions[fullName];
        var needsUpdate = false;
        if (upstream != null && inst.version != null) {
          needsUpdate = wsVersionCmp(upstream, inst.version) > 0;
        } else if (upstream != null && inst.version == null) {
          needsUpdate = true;
        } else if (upstream == null) {
          needsUpdate = true; // fail-open: cannot prove equality
        }
        if (needsUpdate) {
          action = btn('color:var(--dta-warn)', wsT('update'));
          action.addEventListener('click', function () { doInstall(fullName); });
        } else {
          action = wsH('span', 'flex:none;font-size:11px;color:var(--dta-ok)', '✓ ' + wsT('installed2'));
        }
      }

      var kids = [
        wsH('div', 'display:flex;align-items:center;gap:8px;min-width:0', [
          wsH('span', 'font-weight:600;font-size:13px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1;min-width:0', repo.name || fullName),
          wsH('span', 'flex:none;font-size:11px;color:var(--dta-muted)', '★ ' + stars),
          action,
        ]),
        wsH('div', 'font-size:11px;color:var(--dta-muted);margin-top:3px', wsT('by', { author: author }) + (inst && inst.version ? ' · ' + wsT('version', { v: inst.version }) : '')),
      ];
      if (desc) {
        kids.push(wsH('div', 'font-size:12px;color:var(--dta-fg);opacity:.85;margin-top:6px;overflow:hidden;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical', desc));
      }
      var card = wsH('div',
        'border:1px solid var(--dta-border);border-radius:8px;padding:10px 12px;margin-bottom:8px;background:var(--dta-card)', kids);
      card.addEventListener('mouseenter', function () { card.style.borderColor = 'var(--dta-accent)'; });
      card.addEventListener('mouseleave', function () { card.style.borderColor = 'var(--dta-border)'; });
      return card;
    }

    function renderDiscover() {
      var box = wsH('div', 'flex:1;min-height:0;overflow-y:auto;padding:12px');
      var bar = wsH('div', 'display:flex;align-items:center;gap:8px;margin-bottom:10px');
      var ref = btn(null, wsT('refresh'));
      ref.addEventListener('click', function () { loadDiscover(true); });
      bar.appendChild(ref);
      if (state.gh.loading) {
        bar.appendChild(wsH('span', 'font-size:11px;color:var(--dta-muted)', wsT('loading')));
      }
      box.appendChild(bar);
      if (state.gh.error) {
        box.appendChild(wsH('div', 'padding:16px;text-align:center;font-size:12px;color:var(--dta-err)', wsT('searchError') + ': ' + state.gh.error));
      } else if (state.gh.items && !state.gh.items.length) {
        box.appendChild(wsH('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)', wsT('noResults')));
      } else if (state.gh.items) {
        for (var i = 0; i < state.gh.items.length; i++) {
          box.appendChild(discoverCard(state.gh.items[i]));
        }
      } else {
        box.appendChild(wsH('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)', wsT('loading')));
      }
      return box;
    }

    function render() {
      if (dead) return;
      clearRoot();
      if (state.daemonDead && !state.installed.length) {
        root.appendChild(renderDaemonDead());
        return;
      }
      root.appendChild(renderHeader());
      root.appendChild(state.tab === 'discover' ? renderDiscover() : renderInstalled());
    }

    // ---------- bootstrap ----------
    ensureSubscription();
    root.appendChild(wsH('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)', wsT('loading')));
    loadInstalled();

    return function () {
      dead = true;
      timers.forEach(clearTimeout);
      for (var i = 0; i < unsubs.length; i++) {
        try { unsubs[i](); } catch (_) {}
      }
    };
  }

  // workshop icon: a simple toolbox/shop glyph as a data-url svg (the icon
  // pipeline accepts only text glyphs or image urls — CSP forbids inline svg)
  var WS_ICON = 'data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIyNCIgaGVpZ2h0PSIyNCIgdmlld0JveD0iMCAwIDI0IDI0IiBmaWxsPSJub25lIiBzdHJva2U9IiNmZmZmZmYiIHN0cm9rZS13aWR0aD0iMiI+PHBhdGggZD0iTTMgOWwxLjUtNWgxNUwyMSA5Ii8+PHBhdGggZD0iTTMgOWgxOHYxMGExIDEgMCAwIDEtMSAxSDRhMSAxIDAgMCAxLTEtMXoiLz48cGF0aCBkPSJNOSAxM2g2Ii8+PC9zdmc+';

  window.DevinTabAPI = {
    registerTab: function (def) {
      if (!def || !def.id || typeof def.mount !== 'function') {
        throw new Error('DevinTabAPI.registerTab: {id, mount} required');
      }
      var type = typeOf(def.id);
      // reserved namespace: 'workshop' would overwrite the built-in workshop's
      // own registry def (typeOf prefixes dta_ — a user id 'workshop' collides
      // with the system tab), 'plugins' is the daemon service namespace. A user
      // plugin grabbing either breaks the platform itself, so reject loudly.
      if (!allowReservedRegistration && (type === 'dta_workshop' || type === 'dta_plugins')) {
        throw new Error('DevinTabAPI.registerTab: id "' + def.id + '" is reserved for system use');
      }
      registry[type] = def;
      // late async registration inside a fresh eval window: attribute the type
      // to that plugin so zombie cleanup and the vanish path can remove it
      if (dynRecentEval.id && Date.now() < dynRecentEval.until) {
        var lt = dynLoader.types[dynRecentEval.id];
        if (lt && !lt[type]) lt[type] = def;
      }
      // registration (or re-registration after a failed first attempt) must rebuild
      // the icon fresh — the cache memoizes even negative lookups, so without this
      // a type once rendered icon-less stays icon-less forever
      if (type in iconCache) delete iconCache[type];
      // live-push into the exposed menu-type array (patched as window.__dtaKt)
      if (window.__dtaKt && window.__dtaKt.indexOf(type) === -1) {
        window.__dtaKt.push(type);
      }
      dtaRegistryChanged();
    },
    unregisterTab: function (id) {
      var type = typeOf(id);
      delete registry[type];
      // drop the memoized icon so a later re-registration rebuilds it fresh
      if (type in iconCache) delete iconCache[type];
      if (window.__dtaKt) {
        var i = window.__dtaKt.indexOf(type);
        if (i !== -1) window.__dtaKt.splice(i, 1);
      }
      dtaRegistryChanged();
    },
    // hooks consumed by patched fallback in label/icon registry (mv) —
    // safe to call before registration (returns undefined → fallback text)
    getTitle: function (type) {
      var def = registry[type];
      return def && def.title;
    },
    getIcon: function (type) {
      return buildIcon(type);
    },
    __getDef: function (type) {
      return registry[type];
    },
    // called by the Kt-exposure patch after the lazy menu init runs:
    // pushes types that registered before window.__dtaKt existed
    __flushKt: function () {
      if (!window.__dtaKt) return;
      // system (front-priority) types lead the menu: unshift in reverse so
      // their registration order survives at the head of the array
      for (var fi = frontTypes.length - 1; fi >= 0; fi--) {
        var ft = frontTypes[fi];
        if (registry[ft] && window.__dtaKt.indexOf(ft) === -1) {
          window.__dtaKt.unshift(ft);
        }
      }
      for (var type in registry) {
        if (window.__dtaKt.indexOf(type) === -1) {
          window.__dtaKt.push(type);
        }
      }
    },
    __listTypes: function () {
      return Object.keys(registry);
    },
  };

  // expose host for the patched render-dispatch injection (DTA_HOST referenced there)
  window.__DTA_HOST = DTA_HOST;

  // ==== system bootstrap ====
  // 1. The built-in Tabs Workshop registers FIRST — the runtime executes before
  //    every baked plugin in the bundle, and registerSystemTab additionally
  //    pins the type to the head of the "+" menu array (see frontTypes), so the
  //    workshop is always the top entry no matter when the lazy menu init runs.
  try {
    registerSystemTab({
      id: 'dta_workshop',
      title: 'Tabs Workshop',
      icon: WS_ICON,
      mount: workshopMount,
    });
  } catch (err) {
    dtaLogErr('failed to register the Tabs Workshop system tab:', err);
  }

  // 2. Dynamic plugin loader: first listDynamic sync is queued behind the rpc
  //    connection and re-runs on every reconnect; degrades silently when the
  //    daemon is too old to know plugins.listDynamic.
  try { initDynamicLoader(); } catch (err) {
    dtaLogErr('dynamic plugin loader init failed:', err);
  }
})();
// The patched ER dispatch references DTA_HOST via window.__DTA_HOST to avoid
// module-scope name collisions entirely.
