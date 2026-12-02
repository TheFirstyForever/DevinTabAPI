// === DevinTabAPI runtime bridge — injected by core/patch.py into WorkspaceTabPanel chunk ===
// Provides window.DevinTabAPI.registerTab() for plugin tabs with `dta_` type prefix.
// Zero dependencies on minified names EXCEPT OR (jsx runtime, verified present in this chunk).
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
      var timer = setTimeout(function () {
        if (st.pending[id]) {
          delete st.pending[id];
          rpcRemoveFromQueue(st, id);
          reject(new Error('rpc invoke timeout'));
        }
      }, 30000);
      st.pending[id] = { resolve: resolve, reject: reject, timer: timer, sent: false };
      if (rpcSend(st, str)) {
        st.pending[id].sent = true;
      } else {
        st.queue.push({ id: id, str: str });
      }
    });
  }

  function buildRpcApi(ctx) {
    var tabId = ctx.id;
    return {
      invoke: function (method, params) {
        var st = getRpcState();
        return rpcInvoke(st, tabId, method, params);
      },
      subscribe: function (channel, cb) {
        if (typeof cb !== 'function') {
          throw new Error('DevinTabAPI rpc.subscribe: callback required');
        }
        var st = getRpcState();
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
      },
    };
  }

  // ---------------------------------------------------------------------------
  // ui — theme detection (MutationObserver) + Devin-style toasts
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

  function applyBadge(d, node) {
    if (d.badgeValue === null || d.badgeValue === undefined) {
      if (d.badgeEl && d.badgeEl.parentNode) d.badgeEl.parentNode.removeChild(d.badgeEl);
      return;
    }
    var el = d.badgeEl;
    if (!el) {
      el = document.createElement('span');
      el.className = 'dta-tab-badge';
      el.style.cssText =
        'position:absolute;top:-5px;right:-5px;min-width:15px;height:15px;line-height:15px;' +
        'padding:0 4px;border-radius:8px;background:#ef4444;color:#fff;font-size:9px;' +
        'font-weight:600;text-align:center;pointer-events:none;z-index:20;box-sizing:border-box';
      d.badgeEl = el;
    }
    var txt = String(d.badgeValue);
    if (el.textContent !== txt) el.textContent = txt;
    if (el.parentNode !== node) node.appendChild(el);
  }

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
    applyBadge(d, node);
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
      badgeValue: null,
      statusValue: null,
      titleOverride: null,
      badgeEl: null,
      statusEl: null,
      statusApplied: null,
      titleTarget: null,
      observer: null,
    };
    tabDecos.push(d);
    ensureTabSweep();
    sweepDeco(d);
    return {
      setBadge: function (value) {
        d.badgeValue = (value === null || value === undefined) ? null : String(value);
        sweepDeco(d);
      },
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

  window.DevinTabAPI = {
    registerTab: function (def) {
      if (!def || !def.id || typeof def.mount !== 'function') {
        throw new Error('DevinTabAPI.registerTab: {id, mount} required');
      }
      var type = typeOf(def.id);
      registry[type] = def;
      // live-push into the exposed menu-type array (patched as window.__dtaKt)
      if (window.__dtaKt && window.__dtaKt.indexOf(type) === -1) {
        window.__dtaKt.push(type);
      }
    },
    unregisterTab: function (id) {
      var type = typeOf(id);
      delete registry[type];
      if (window.__dtaKt) {
        var i = window.__dtaKt.indexOf(type);
        if (i !== -1) window.__dtaKt.splice(i, 1);
      }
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
})();
// The patched ER dispatch references DTA_HOST via window.__DTA_HOST to avoid
// module-scope name collisions entirely.
