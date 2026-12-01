// === Subagents tab plugin for DevinTabAPI ===
// Self-contained: zero dependencies on Devin bundle internals.
// Data: devin-tab-cli daemon (ws://127.0.0.1:8793) via context.rpc —
// reactive subscribe/invoke instead of the old 5s HTTP polling.
// Contract: window.DevinTabAPI.registerTab({id, title, icon, mount(container, context)})
// NOTE: the client enforces TrustedTypes CSP — NO innerHTML/DOMParser anywhere.
// Everything is built with createElement/textContent.
(function () {
  // the white robot svg data-url, carried over verbatim from plugin.js
  var ICON = 'data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIyNCIgaGVpZ2h0PSIyNCIgdmlld0JveD0iMCAwIDI0IDI0IiBmaWxsPSJub25lIiBzdHJva2U9IiNmZmZmZmYiIHN0cm9rZS13aWR0aD0iMiI+PHBhdGggZD0iTTEyIDJ2MiIvPjxyZWN0IHg9IjciIHk9IjQiIHdpZHRoPSIxMCIgaGVpZ2h0PSI3IiByeD0iMiIvPjxwYXRoIGQ9Ik0xMCA3LjVoLjAxIi8+PHBhdGggZD0iTTE0IDcuNWguMDEiLz48cGF0aCBkPSJNMTIgMTF2NiIvPjxwYXRoIGQ9Ik01IDE3di0zaDE0djMiLz48cmVjdCB4PSIyLjUiIHk9IjE3IiB3aWR0aD0iNSIgaGVpZ2h0PSI1IiByeD0iMSIvPjxyZWN0IHg9IjkuNSIgeT0iMTciIHdpZHRoPSI1IiBoZWlnaHQ9IjUiIHJ4PSIxIi8+PHJlY3QgeD0iMTYuNSIgeT0iMTciIHdpZHRoPSI1IiBoZWlnaHQ9IjUiIHJ4PSIxIi8+PC9zdmc+';

  // ---------- i18n ----------
  // English is the default interface language; Russian is the alternative.
  // The choice persists in localStorage and applies on the next remount,
  // plus live via re-render when the toggle is clicked.
  var I18N = {
    en: {
      flag: '🇬🇧',
      langTitle: 'Switch to Russian',
      statusActive: 'active',
      statusStalled: 'stalled',
      statusDone: 'completed',
      justNow: 'just now',
      minutesAgo: '{n} min ago',
      hoursAgo: '{n} h ago',
      daysAgo: '{n} d ago',
      todoCount: '{n} tasks',
      linesCount: '{n} lines',
      msgCount: '{n} messages',
      loading: 'loading…',
      retry: 'retry',
      daemonDeadTitle: 'Daemon unavailable',
      daemonDeadText: 'daemon unavailable — run ',
      noDaemonConnection: 'No connection to the daemon',
      noAgents: 'No running subagents',
      sectionActive: 'ACTIVE',
      sectionDone: 'COMPLETED',
      back: '← back',
      thinking: 'thinking',
      emptyResult: '(empty result)',
      hide: 'hide',
      showFull: 'show full',
      insertIntoChat: 'Insert into chat',
      noFinalAnswer: 'The subagent has no final answer to insert',
      noDaemonData: 'No connection to the daemon — subagent data unavailable',
      detailsLoadFailed: 'Failed to load subagent data',
      completedToast: 'Subagent completed: {x}',
    },
    ru: {
      flag: '🇷🇺',
      langTitle: 'Переключить на английский',
      statusActive: 'активные',
      statusStalled: 'зависшие',
      statusDone: 'завершённые',
      justNow: 'только что',
      minutesAgo: '{n} мин назад',
      hoursAgo: '{n} ч назад',
      daysAgo: '{n} дн назад',
      todoCount: '{n} задач(а)',
      linesCount: '{n} строк',
      msgCount: 'сообщений: {n}',
      loading: 'загрузка…',
      retry: 'повторить',
      daemonDeadTitle: 'Демон недоступен',
      daemonDeadText: 'демон недоступен — запустите ',
      noDaemonConnection: 'Нет связи с демоном',
      noAgents: 'Нет запущенных субагентов',
      sectionActive: 'АКТИВНЫЕ',
      sectionDone: 'ЗАВЕРШИВШИЕ',
      back: '← назад',
      thinking: 'размышление',
      emptyResult: '(пустой результат)',
      hide: 'скрыть',
      showFull: 'показать полностью',
      insertIntoChat: 'Вставить в чат',
      noFinalAnswer: 'У субагента нет финального ответа для вставки',
      noDaemonData: 'Нет связи с демоном — данные субагента недоступны',
      detailsLoadFailed: 'Не удалось загрузить данные субагента',
      completedToast: 'Субагент завершён: {x}',
    },
  };

  var LANG_KEY = 'dta-subagents-lang';
  var lang = (function () {
    try {
      var v = window.localStorage && window.localStorage.getItem(LANG_KEY);
      if (v === 'ru' || v === 'en') return v;
    } catch (_) {}
    return 'en';
  })();

  function setLang(v) {
    lang = v;
    try { window.localStorage && window.localStorage.setItem(LANG_KEY, v); } catch (_) {}
  }

  // dictionary lookup with a tiny {placeholder} substitution;
  // falls back to english, then to the bare key, so a missing entry never crashes rendering
  function t(key, vars) {
    var s = (I18N[lang] && I18N[lang][key]);
    if (s == null) s = I18N.en[key];
    if (s == null) return key;
    if (vars) {
      for (var k in vars) {
        s = s.split('{' + k + '}').join(String(vars[k]));
      }
    }
    return s;
  }

  // tiny DOM builder: h('div', 'cssText', [kids|strings], {key:val attrs})
  function h(tag, css, kids, attrs) {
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

  function tsMs(v) {
    var n = Number(v);
    if (!isFinite(n)) return 0;
    return n < 1e12 ? n * 1000 : n;
  }

  function isActive(agent) {
    // real lifecycle status from extractor (chain_status) wins;
    // fall back to the time-based heuristic when the field is absent
    if (agent && agent.status) return agent.status === 'running';
    return (Date.now() - tsMs(agent.updated_at)) < 15 * 60 * 1000;
  }

  // explicit status presentation: dot color/glow + russian label.
  // unknown/absent status -> derive from the activity heuristic
  function statusInfo(agent) {
    var key = agent && agent.status;
    if (key !== 'running' && key !== 'done' && key !== 'stalled') {
      key = isActive(agent) ? 'running' : 'done';
    }
    if (key === 'running') return { key: key, label: t('statusActive'), color: 'var(--dta-ok)', glow: true };
    if (key === 'stalled') return { key: key, label: t('statusStalled'), color: 'var(--dta-warn)', glow: false };
    return { key: 'done', label: t('statusDone'), color: 'var(--dta-muted)', glow: false };
  }

  function ago(v) {
    var ms = tsMs(v);
    if (!ms) return '';
    var d = Date.now() - ms;
    if (d < 0) d = 0;
    var min = Math.floor(d / 60000);
    if (min < 1) return t('justNow');
    if (min < 60) return t('minutesAgo', { n: min });
    var hr = Math.floor(min / 60);
    if (hr < 24) return t('hoursAgo', { n: hr });
    return t('daysAgo', { n: Math.floor(hr / 24) });
  }

  function hhmm(v) {
    var ms = tsMs(v);
    if (!ms) return '';
    var d = new Date(ms);
    function pad(x) { return (x < 10 ? '0' : '') + x; }
    return pad(d.getHours()) + ':' + pad(d.getMinutes());
  }

  // ---------- theme detection + CSS variables ----------
  // Values reference client variables (var(--vscode-*)) with per-theme fallbacks,
  // so the tab follows the client palette when available and still looks right
  // when those variables are absent.
  var THEMES = {
    dark: {
      fg: 'var(--vscode-foreground, #d4d4d4)',
      bg: 'var(--vscode-editor-background, #1e1e1e)',
      muted: 'var(--vscode-descriptionForeground, #9ca3af)',
      border: 'var(--vscode-panel-border, rgba(255,255,255,.12))',
      card: 'var(--vscode-editorWidget-background, rgba(255,255,255,.04))',
      card2: 'var(--vscode-textCodeBlock-background, rgba(0,0,0,.25))',
      hover: 'rgba(255,255,255,.07)',
      accent: 'var(--vscode-textLink-foreground, #4da6ff)',
      userBg: 'var(--vscode-textBlockQuote-background, rgba(77,163,255,.14))',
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
      userBg: 'var(--vscode-textBlockQuote-background, rgba(37,99,235,.10))',
      ok: 'var(--vscode-testing-iconPassed, #16a34a)',
      err: 'var(--vscode-errorForeground, #dc2626)',
      warn: 'var(--vscode-editorWarning-foreground, #ca8a04)',
    },
  };

  function detectTheme() {
    var cls = '';
    try {
      cls = String((document.documentElement && document.documentElement.className) || '') + ' ' +
            String((document.body && document.body.className) || '');
    } catch (_) {}
    if (/vscode-light/i.test(cls)) return 'light';
    if (/vscode-dark|vscode-high-contrast/i.test(cls)) return 'dark';
    if (/(^|\s|_)light(\s|$|_)/i.test(cls)) return 'light';
    if (/(^|\s|_)dark(\s|$|_)/i.test(cls)) return 'dark';
    try {
      if (window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches) return 'light';
    } catch (_) {}
    return 'dark';
  }

  // forced: 'dark' | 'light' | null — when the SDK provides a theme it wins,
  // otherwise the DOM/media-query heuristic decides (legacy fallback)
  function applyTheme(root, forced) {
    var name = (forced === 'light' || forced === 'dark') ? forced : detectTheme();
    var theme = THEMES[name] || THEMES.dark;
    root.className = 'dta-root ' + (name === 'light' ? 'dta-theme-light' : 'dta-theme-dark');
    for (var k in theme) {
      root.style.setProperty('--dta-' + k, theme[k]);
    }
  }

  // ---------- text shaping helpers ----------
  function oneLine(s, max) {
    s = String(s == null ? '' : s);
    var i = s.indexOf('\n');
    if (i !== -1) s = s.slice(0, i);
    if (s.length > max) s = s.slice(0, max - 1) + '…';
    return s;
  }

  function countLines(s) {
    return s ? String(s).split('\n').length : 0;
  }

  function firstLines(s, n) {
    return String(s).split('\n').slice(0, n).join('\n');
  }

  // Real db shape: tool_calls entries are flat — {id, name, arguments (object!), index, kind}.
  // arguments arrive already parsed; older/other shapes (function{name,arguments(json string)})
  // are handled defensively.
  function tcName(tc) {
    return tc.name || (tc.function && tc.function.name) || 'tool';
  }

  function tcArgs(tc) {
    var a = tc.arguments != null ? tc.arguments : (tc.function && tc.function.arguments);
    if (typeof a === 'string') {
      try { return JSON.parse(a); } catch (_) { return a; }
    }
    return a;
  }

  function argsToJson(args) {
    if (args == null) return '';
    if (typeof args === 'string') return args;
    try { return JSON.stringify(args, null, 2); } catch (_) { return String(args); }
  }

  // tool_call_id format in db: "exec:0#<hex>" — tool name is the prefix before ':'
  function toolNameFromId(id) {
    if (!id) return '';
    var s = String(id);
    var i = s.indexOf(':');
    return i === -1 ? s : s.slice(0, i);
  }

  var KEY_FIELDS = {
    exec: 'command', read: 'file_path', write: 'file_path', edit: 'file_path',
    grep: 'pattern', find_file_by_name: 'pattern', web_search: 'query', webfetch: 'url',
    notebook_edit: 'notebook_path', notebook_read: 'notebook_path',
    browser_preview: 'url', browser_tab: 'url',
    get_output: 'shell_id', kill_shell: 'shell_id', write_to_process: 'shell_id',
    run_subagent: 'task', read_subagent: 'shell_id', ask_user_question: 'question',
    skill: 'name', mcp_call_tool: 'tool_name', code_search: 'search_term',
    request_scope: 'path', close_browser_preview: 'preview_id',
  };

  // short human-readable gist of tool call arguments for the collapsed header line
  function summarizeArgs(name, args) {
    if (args == null) return '';
    if (typeof args === 'string') return oneLine(args, 90);
    if (typeof args !== 'object') return String(args);
    if (name === 'todo_write' && Array.isArray(args.todos)) {
      return t('todoCount', { n: args.todos.length });
    }
    var kf = KEY_FIELDS[name];
    if (kf && args[kf] != null) return oneLine(String(args[kf]), 90);
    for (var k in args) {
      var v = args[k];
      if (typeof v === 'string' && v) return oneLine(v, 90);
      if (typeof v === 'number' || typeof v === 'boolean') return k + ': ' + v;
    }
    return '';
  }

  function mount(container, context) {
    context = context || {};
    // SDK modules — every single one is optional, everything degrades defensively
    var sdkTab = context.tab || null;
    var sdkChat = context.chat || null;
    var sdkSession = context.session || null;
    var sdkUi = context.ui || null;
    var sdkCommands = context.commands || null;
    var tabVisible = true; // assume visible until the host tells us otherwise
    // NOTE: context.rpc is intentionally NOT captured — it is re-read at every use,
    // so a host that injects it lazily still becomes usable after a retry click.

    var currentSessionId = (sdkSession && sdkSession.id != null) ? sdkSession.id : null;
    // the session id can arrive lazily (host props resolve after first mount) —
    // always re-read it fresh instead of trusting the mount-time snapshot
    function getSessionId() {
      var fresh = (sdkSession && sdkSession.id != null) ? sdkSession.id : null;
      if (fresh) currentSessionId = fresh;
      return currentSessionId;
    }
    var state = { view: 'list', agent: null, agents: [], messages: [], daemonDead: false, expanded: {} };
    // last successfully loaded detail chain — lets the insert-into-chat button reuse
    // already-fetched data after the user returns to the list
    var detailsCache = { session_id: null, agent_id: null, messages: [] };
    var dead = false;
    var timers = [];
    var unsubs = []; // teardown functions from sdk subscriptions
    var subscribed = false;

    // persistent root: theme variables live here and are NOT recreated on re-renders,
    // so theme switching is flicker-free and cheap
    var root = h('div',
      'height:100%;width:100%;min-height:0;display:flex;flex-direction:column;' +
      'font-size:13px;line-height:1.5;color:var(--dta-fg);background:var(--dta-bg);overflow:hidden');

    // ---------- theme: SDK first, DOM/media-query fallback ----------
    function sdkTheme() {
      var t = sdkUi && sdkUi.theme;
      return (t === 'light' || t === 'dark') ? t : null;
    }
    function reapplyTheme() {
      if (!dead) applyTheme(root, sdkTheme());
    }
    applyTheme(root, sdkTheme());
    container.appendChild(root);

    var hasSdkThemeFeed = !!(sdkUi && typeof sdkUi.onThemeChange === 'function');
    if (hasSdkThemeFeed) {
      try {
        var unTheme = sdkUi.onThemeChange(function () { reapplyTheme(); });
        if (typeof unTheme === 'function') unsubs.push(unTheme);
      } catch (_) {}
    }

    // legacy live theme tracking — only when the SDK can't feed us theme changes:
    // client flips classes on <html>/<body>, plus OS-level fallback
    var mo = null, mq = null, mqHandler = null;
    if (!hasSdkThemeFeed) {
      try {
        mo = new MutationObserver(function () { reapplyTheme(); });
        if (document.documentElement) {
          mo.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] });
        }
        if (document.body) {
          mo.observe(document.body, { attributes: true, attributeFilter: ['class'] });
        }
      } catch (_) { mo = null; }
      try {
        if (window.matchMedia) {
          mq = window.matchMedia('(prefers-color-scheme: dark)');
          mqHandler = function () { reapplyTheme(); };
          if (mq.addEventListener) mq.addEventListener('change', mqHandler);
          else if (mq.addListener) mq.addListener(mqHandler);
        }
      } catch (_) { mq = null; }
    }

    // ---------- collapse-state (survives re-renders) ----------
    function isOpen(key, dflt) {
      return key in state.expanded ? state.expanded[key] : dflt;
    }
    function toggleKey(key, dflt) {
      state.expanded[key] = !isOpen(key, dflt);
      render('preserve');
    }

    // ---------- data layer: daemon rpc ----------

    function hasRpc() {
      var r = context.rpc;
      return !!(r && typeof r.invoke === 'function');
    }

    // invoke wrapper: never throws synchronously, never leaks an unhandled rejection —
    // always returns a real promise settled exactly once
    function rpcInvoke(method, params) {
      return new Promise(function (resolve, reject) {
        var r = context.rpc;
        if (!r || typeof r.invoke !== 'function') {
          reject(new Error('rpc unavailable'));
          return;
        }
        var p;
        try { p = r.invoke(method, params); } catch (e) { reject(e); return; }
        if (!p || typeof p.then !== 'function') {
          reject(new Error('rpc.invoke returned no promise'));
          return;
        }
        p.then(resolve, reject);
      });
    }

    // getDetails payload tolerance: the chain may come back as a bare array,
    // or wrapped in {messages:[…]} / {chain:[…]} — accept all three
    function extractMessages(d) {
      if (!d) return [];
      if (Array.isArray(d)) return d;
      if (Array.isArray(d.messages)) return d.messages;
      if (Array.isArray(d.chain)) return d.chain;
      return [];
    }

    function sortInPlace() {
      state.agents.sort(function (x, y) {
        return tsMs(y && y.updated_at) - tsMs(x && x.updated_at);
      });
    }

    // self-healing: while the daemon is unreachable (or rpc not connected yet at
    // mount time) keep retrying quietly in the background — the user should never
    // have to press the retry button for a transient startup race
    var retryArmed = false;
    function armAutoRetry() {
      if (retryArmed || dead) return;
      retryArmed = true;
      timers.push(setTimeout(function () {
        retryArmed = false;
        if (dead || !state.daemonDead) return;
        loadList(function () {
          if (!state.daemonDead) {
            updateBadgeAndStatus();
            render();
          }
        });
      }, 3000));
    }

    function loadList(cb) {
      if (!hasRpc()) {
        state.daemonDead = true;
        cb && cb();
        armAutoRetry();
        return;
      }
      // sessionId may be null/undefined — the backend treats a missing
      // sessionId as "all sessions", which is exactly what we want then
      rpcInvoke('subagents.list', { sessionId: getSessionId() }).then(function (d) {
        state.daemonDead = false;
        state.agents = (d && d.agents) || [];
        sortInPlace();
        cb && cb();
      }).catch(function () {
        state.daemonDead = true;
        cb && cb();
        armAutoRetry();
      });
    }

    function loadChain(agent, cb) {
      if (!hasRpc()) {
        state.daemonDead = true;
        cb && cb();
        return;
      }
      rpcInvoke('subagents.getDetails', {
        sessionId: agent.session_id,
        subagentId: agent.agent_id,
      }).then(function (d) {
        state.daemonDead = false;
        state.messages = extractMessages(d);
        // remember whose chain this is — the insert button reuses it without refetching
        detailsCache.session_id = agent.session_id;
        detailsCache.agent_id = agent.agent_id;
        detailsCache.messages = state.messages;
        cb && cb();
      }).catch(function () {
        state.daemonDead = true;
        cb && cb();
      });
    }

    // ---------- push merging ----------

    function sameAgent(a, b) {
      return !!(a && b) && a.agent_id === b.agent_id && a.session_id === b.session_id;
    }

    // the session of any row, snake or camel case, with a fallback when absent
    function rowSession(row, fallback) {
      if (!row || typeof row !== 'object') return fallback;
      if (row.session_id != null) return row.session_id;
      if (row.sessionId != null) return row.sessionId;
      return fallback;
    }

    // backend pushes cover ALL sessions in one frame and carry no top-level
    // sessionId — rows carry their own session_id. A push applies when any of
    // its rows belongs to the viewed session; unknown session (null) accepts all
    function pushApplies(payload) {
      if (!payload) return false;
      var sid = getSessionId();
      if (sid == null) return true;
      if (payload.sessionId != null) return payload.sessionId === sid;
      var changed = payload.changed || [];
      for (var i = 0; i < changed.length; i++) {
        if (rowSession(changed[i], null) === sid) return true;
      }
      var removed = payload.removed || [];
      for (i = 0; i < removed.length; i++) {
        if (rowSession(removed[i], null) === sid) return true;
      }
      return false;
    }

    // removed entries come in defensive shapes: plain agent-id strings or
    // objects with snake/camel case keys; missing session falls back to the push's own
    function removedRef(r, pushSession) {
      if (r && typeof r === 'object') {
        var rs = r.session_id != null ? r.session_id : (r.sessionId != null ? r.sessionId : pushSession);
        var ra = r.agent_id != null ? r.agent_id : (r.agentId != null ? r.agentId : r.id);
        return { session: rs, agent: ra };
      }
      return { session: pushSession, agent: r };
    }

    // upsert changed / drop removed — rows are filtered per-row by session,
    // because one backend push frame covers every session in the database
    function mergePush(payload) {
      var changed = payload.changed || [];
      var removed = payload.removed || [];
      var sid = getSessionId();
      var completed = [];
      var i, j, a, ex;
      for (i = 0; i < changed.length; i++) {
        a = changed[i];
        if (!a || a.agent_id == null) continue;
        if (sid != null && rowSession(a, payload.sessionId) !== sid) continue;
        var found = false;
        for (j = 0; j < state.agents.length; j++) {
          ex = state.agents[j];
          if (ex && ex.agent_id === a.agent_id && ex.session_id === a.session_id) {
            if (statusInfo(a).key === 'done' && statusInfo(ex).key !== 'done') {
              completed.push(a);
            }
            state.agents[j] = a;
            found = true;
            break;
          }
        }
        if (!found) {
          // a brand-new agent already done is a discovery, not a transition — no toast
          state.agents.push(a);
        }
      }
      for (i = 0; i < removed.length; i++) {
        var ref = removedRef(removed[i], payload.sessionId);
        if (ref.agent == null) continue;
        if (sid != null && ref.session != null && ref.session !== sid) continue;
        for (j = state.agents.length - 1; j >= 0; j--) {
          ex = state.agents[j];
          if (ex && ex.agent_id === ref.agent &&
              (ref.session == null || ex.session_id === ref.session)) {
            state.agents.splice(j, 1);
          }
        }
      }
      sortInPlace();
      return completed;
    }

    // ---------- sdk side effects ----------

    function toast(message, type) {
      if (sdkUi && typeof sdkUi.showToast === 'function') {
        try { sdkUi.showToast(message, type); } catch (_) {}
      }
    }

    function fireCompletionToasts(completed) {
      if (tabVisible) return; // the user is looking right at the tab — no noise
      for (var i = 0; i < completed.length; i++) {
        var a = completed[i];
        toast(t('completedToast', { x: oneLine(a.first_prompt || a.agent_id, 60) }), 'success');
      }
    }

    // tab status pill: running while any agent runs, idle otherwise
    function updateBadgeAndStatus() {
      if (!sdkTab) return;
      var n = 0;
      for (var i = 0; i < state.agents.length; i++) {
        if (state.agents[i] && state.agents[i].status === 'running') n++;
      }
      try {
        if (typeof sdkTab.setStatus === 'function') sdkTab.setStatus(n > 0 ? 'running' : 'idle');
      } catch (_) {}
    }

    function onPush(payload) {
      if (dead) return;
      if (!pushApplies(payload)) return;
      // a push is proof of life — clear the degradation flag if it was set
      state.daemonDead = false;

      var completed = mergePush(payload);
      fireCompletionToasts(completed);
      updateBadgeAndStatus();

      // live-update of the open detail view: if the expanded agent is among
      // the changed ones, refresh its chain and re-render in place
      var expandedTouched = false;
      if (state.view === 'chat' && state.agent && payload.changed) {
        for (var i = 0; i < payload.changed.length; i++) {
          if (sameAgent(payload.changed[i], state.agent)) {
            state.agent = payload.changed[i]; // keep the card data fresh
            expandedTouched = true;
            break;
          }
        }
      }
      if (expandedTouched && state.view === 'chat') {
        loadChain(state.agent, function () {
          if (state.view === 'chat') render();
        });
      } else if (state.view === 'list') {
        render();
      }
    }

    // idempotent subscription setup — called at mount and again after a
    // successful retry, in case rpc only appeared later
    function ensureSubscription() {
      if (subscribed) return;
      var r = context.rpc;
      if (!r || typeof r.subscribe !== 'function') return;
      try {
        var un = r.subscribe('subagents:update', onPush);
        if (typeof un === 'function') unsubs.push(un);
        subscribed = true;
      } catch (_) {}
    }

    function retryLoad() {
      if (dead) return;
      state.daemonDead = false;
      clearRoot();
      root.appendChild(h('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)', t('loading')));
      loadList(function () {
        if (!state.daemonDead) ensureSubscription();
        updateBadgeAndStatus();
        render();
      });
    }

    function clearRoot() {
      while (root.firstChild) root.removeChild(root.firstChild);
    }

    // ---------- scroll preservation ----------
    function capScroll() {
      var box = root.querySelector('.sv-scroll');
      if (!box) return null;
      return {
        view: box.getAttribute('data-view'),
        top: box.scrollTop,
        atBottom: box.scrollHeight - box.scrollTop - box.clientHeight < 40,
      };
    }

    function applyScroll(box, target) {
      box.scrollTop = target === 'bottom' ? box.scrollHeight : target;
    }

    function restoreScroll(st, mode) {
      var box = root.querySelector('.sv-scroll');
      if (!box) return;
      var target = null;
      if (mode === 'bottom') target = 'bottom';
      else if (!st || st.view !== box.getAttribute('data-view')) {
        // fresh view: chat opens pinned to the latest activity, list starts at top
        if (state.view === 'chat') target = 'bottom';
      }
      else if (mode === 'preserve') target = st.top;
      // auto: hold the bottom only if the user was already there
      else target = (state.view === 'chat' && st.atBottom) ? 'bottom' : st.top;
      if (target === null) return;
      applyScroll(box, target);
      // The scrollbox is rebuilt fresh every render: assigning scrollTop before
      // the browser's first layout pass clamps it back to 0 — re-apply across
      // the next frames so the position survives layout settling.
      var tries = 0;
      function again() {
        if (!box.isConnected) return;
        applyScroll(box, target);
        if (++tries < 4) requestAnimationFrame(again);
      }
      requestAnimationFrame(again);
    }

    // ---------- shared bits ----------
    function renderDaemonDead() {
      var retry = h('button',
        'cursor:pointer;border:1px solid var(--dta-border);border-radius:6px;padding:3px 12px;' +
        'margin-top:12px;font-size:12px;background:transparent;color:var(--dta-fg)', t('retry'));
      retry.addEventListener('mouseenter', function () { retry.style.background = 'var(--dta-hover)'; });
      retry.addEventListener('mouseleave', function () { retry.style.background = 'transparent'; });
      retry.addEventListener('click', function () { retryLoad(); });
      return h('div', 'display:flex;flex:1;align-items:center;justify-content:center;padding:24px;font-size:13px;color:var(--dta-muted)',
        h('div', 'max-width:420px;text-align:center', [
          h('div', 'font-weight:600;margin-bottom:8px;color:var(--dta-fg)', t('daemonDeadTitle')),
          h('div', null, [
            t('daemonDeadText'),
            h('span', 'font-family:monospace;font-size:12px;color:var(--dta-accent)', 'devin-tab-cli daemon'),
          ]),
          retry,
        ]));
    }

    function triangle(open) {
      return h('span', 'flex:none;width:11px;font-size:9px;color:var(--dta-muted);text-align:center',
        open ? '▾' : '▸');
    }

    function statusDot(color, glow) {
      return h('span', 'width:8px;height:8px;border-radius:50%;flex:none;background:' + color +
        (glow ? ';box-shadow:0 0 5px ' + color : ''));
    }

    // ---------- insert-into-chat ----------
    function lastAssistantText(messages) {
      for (var i = (messages || []).length - 1; i >= 0; i--) {
        var m = messages[i];
        if (m && m.role === 'assistant' && m.content && String(m.content).trim()) {
          return String(m.content).trim();
        }
      }
      return '';
    }

    // cut at a newline when one is conveniently close to the limit
    function truncSummary(s) {
      var MAX = 2000;
      s = String(s || '');
      if (s.length <= MAX) return s;
      var cut = s.slice(0, MAX);
      var nl = cut.lastIndexOf('\n');
      if (nl > MAX * 0.6) cut = cut.slice(0, nl);
      return cut + '\n…';
    }

    function insertAgentSummary(a) {
      if (!sdkChat || typeof sdkChat.insertPrompt !== 'function') return;
      var useMessages = function (msgs) {
        var text = truncSummary(lastAssistantText(msgs));
        if (!text) {
          toast(t('noFinalAnswer'), 'warning');
          return;
        }
        try { sdkChat.insertPrompt(text); } catch (_) {}
      };
      // reuse the already-fetched detail data when this agent's chain was
      // loaded before — saves a refetch roundtrip through the daemon
      if (detailsCache.agent_id != null &&
          detailsCache.agent_id === a.agent_id &&
          detailsCache.session_id === a.session_id &&
          detailsCache.messages && detailsCache.messages.length) {
        useMessages(detailsCache.messages);
        return;
      }
      if (!hasRpc()) {
        toast(t('noDaemonData'), 'error');
        return;
      }
      rpcInvoke('subagents.getDetails', {
        sessionId: a.session_id,
        subagentId: a.agent_id,
      }).then(function (d) {
        var msgs = extractMessages(d);
        detailsCache.session_id = a.session_id;
        detailsCache.agent_id = a.agent_id;
        detailsCache.messages = msgs;
        useMessages(msgs);
      }).catch(function () {
        toast(t('detailsLoadFailed'), 'error');
      });
    }

    // ---------- list view ----------
    function agentCard(a) {
      var info = statusInfo(a);
      // running/stalled keep the round status dot; done shows a dimmed checkmark
      var glyph = info.key === 'done'
        ? h('span', 'width:8px;flex:none;font-size:10px;line-height:1;text-align:center;color:var(--dta-muted)', '✓')
        : statusDot(info.color, info.glow);
      var kids = [
        h('div', 'display:flex;align-items:center;gap:8px;min-width:0', [
          glyph,
          h('span', 'font-weight:600;font-size:13px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1;min-width:0',
            a.first_prompt || a.agent_id),
        ]),
        h('div', 'font-size:11px;color:var(--dta-muted);margin-top:4px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap', [
          a.agent_id.slice(0, 8) + ' · ' + t('msgCount', { n: a.n_messages }) +
          (a.updated_at ? ' · ' + ago(a.updated_at) : '') + ' · ',
          h('span', 'color:' + info.color + ';opacity:.8', info.label),
          (a.session_title && a.session_id !== currentSessionId ? ' · ' + a.session_title : ''),
        ]),
      ];
      // insert-into-chat button — only when the host actually exposes the chat module
      if (sdkChat && typeof sdkChat.insertPrompt === 'function') {
        var btn = h('button',
          'cursor:pointer;border:1px solid var(--dta-border);border-radius:5px;padding:1px 8px;' +
          'font-size:11px;background:transparent;color:var(--dta-accent)', t('insertIntoChat'));
        btn.addEventListener('mouseenter', function () { btn.style.background = 'var(--dta-hover)'; });
        btn.addEventListener('mouseleave', function () { btn.style.background = 'transparent'; });
        btn.addEventListener('click', function (ev) {
          if (ev && ev.stopPropagation) ev.stopPropagation(); // don't expand the card
          insertAgentSummary(a);
        });
        kids.push(h('div', 'display:flex;justify-content:flex-end;margin-top:6px', [btn]));
      }
      var card = h('div',
        'cursor:pointer;border:1px solid var(--dta-border);border-radius:8px;padding:10px 12px;' +
        'margin-bottom:8px;background:var(--dta-card)', kids);
      card.addEventListener('mouseenter', function () {
        card.style.borderColor = 'var(--dta-accent)';
        card.style.background = 'var(--dta-hover)';
      });
      card.addEventListener('mouseleave', function () {
        card.style.borderColor = 'var(--dta-border)';
        card.style.background = 'var(--dta-card)';
      });
      card.addEventListener('click', function () {
        state.view = 'chat';
        state.agent = a;
        state.messages = [];
        render('bottom');
        loadChain(a, function () {
          if (state.view === 'chat') render('bottom');
        });
      });
      return card;
    }

    function sectionLabel(text, top) {
      return h('div',
        'font-size:11px;font-weight:700;letter-spacing:.06em;color:var(--dta-muted);margin:' +
        (top ? '14px' : '4px') + ' 0 8px', text);
    }

    // list header: language toggle flag on the left, per-status counts on the right
    function renderListHeader() {
      var flag = h('button',
        'cursor:pointer;border:1px solid var(--dta-border);border-radius:5px;padding:0 6px;' +
        'font-size:14px;line-height:1.5;background:transparent', t('flag'), { title: t('langTitle') });
      flag.addEventListener('mouseenter', function () { flag.style.background = 'var(--dta-hover)'; });
      flag.addEventListener('mouseleave', function () { flag.style.background = 'transparent'; });
      flag.addEventListener('click', function () {
        setLang(lang === 'en' ? 'ru' : 'en');
        render();
      });
      var counts = { running: 0, stalled: 0, done: 0 };
      for (var i = 0; i < state.agents.length; i++) {
        counts[statusInfo(state.agents[i]).key]++;
      }
      var countKids = [];
      var order = ['running', 'stalled', 'done'];
      var first = true;
      for (var j = 0; j < order.length; j++) {
        var ck = order[j];
        if (!counts[ck]) continue;
        var cinfo = statusInfo({ status: ck });
        if (!first) countKids.push(' · ');
        countKids.push(h('span', 'color:' + cinfo.color, counts[ck] + ' ' + cinfo.label));
        first = false;
      }
      return h('div',
        'flex:none;display:flex;align-items:center;gap:8px;padding:6px 12px;' +
        'border-bottom:1px solid var(--dta-border)', [
        flag,
        h('div', 'flex:1;min-width:0'),
        countKids.length ? h('div', 'flex:none;font-size:11px;color:var(--dta-muted);white-space:nowrap', countKids) : null,
      ]);
    }

    function renderList() {
      var box = h('div', 'flex:1;min-height:0;overflow-y:auto;padding:12px', null,
        { class: 'sv-scroll', 'data-view': 'list' });
      if (!state.agents.length) {
        box.appendChild(h('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)',
          state.daemonDead ? t('noDaemonConnection') : t('noAgents')));
      } else {
        var active = state.agents.filter(isActive);
        var done = state.agents.filter(function (a) { return !isActive(a); });
        if (active.length) {
          box.appendChild(sectionLabel(t('sectionActive'), false));
          active.forEach(function (a) { box.appendChild(agentCard(a)); });
        }
        if (done.length) {
          box.appendChild(sectionLabel(t('sectionDone'), true));
          done.forEach(function (a) { box.appendChild(agentCard(a)); });
        }
      }
      return h('div', 'display:flex;flex-direction:column;flex:1;min-height:0', [renderListHeader(), box]);
    }

    // ---------- chat view: per-activity blocks ----------

    // user prompt — right-aligned tinted bubble
    function userBlock(m) {
      return h('div', 'display:flex;justify-content:flex-end;margin:10px 0',
        h('div', 'max-width:85%;background:var(--dta-userBg);border:1px solid var(--dta-border);' +
          'border-radius:8px;padding:7px 11px;font-size:13px;white-space:pre-wrap;word-break:break-word',
          m.content || ''));
    }

    // thinking/reasoning — italic, dimmed, collapsible with a one-line preview;
    // short thoughts default to expanded, long ones to collapsed
    function thinkingBlock(m) {
      var text = m.thinking || '';
      if (!text) return null;
      var key = 'n' + m.node + ':think';
      var long = countLines(text) > 2 || text.length > 200;
      var dflt = !long;
      var open = isOpen(key, dflt);
      var head = h('div', 'display:flex;align-items:center;gap:6px;cursor:pointer;user-select:none;min-width:0', [
        triangle(open),
        h('span', 'font-size:11px;font-style:italic;font-weight:600;color:var(--dta-muted);flex:none', t('thinking')),
        !open ? h('span', 'font-size:11px;font-style:italic;color:var(--dta-muted);opacity:.75;overflow:hidden;' +
          'text-overflow:ellipsis;white-space:nowrap;flex:1;min-width:0', oneLine(text, 110)) : null,
      ]);
      var box = h('div', 'margin:4px 0;padding-left:8px;border-left:2px solid var(--dta-border)', [head]);
      if (open) {
        box.appendChild(h('div', 'font-size:12px;font-style:italic;color:var(--dta-muted);' +
          'white-space:pre-wrap;word-break:break-word;padding:4px 8px 4px 17px', text));
      }
      head.addEventListener('click', function () { toggleKey(key, dflt); });
      return box;
    }

    // one tool invocation: accent name + argument gist; long args collapse into a pre body
    function toolCallBlock(m, tc, idx) {
      var name = tcName(tc);
      var args = tcArgs(tc);
      var json = argsToJson(args); // pretty-printed, for the expanded body
      var compact = '';
      if (typeof args === 'string') compact = args;
      else if (args != null) { try { compact = JSON.stringify(args); } catch (_) { compact = String(args); } }
      var gist = summarizeArgs(name, args);
      var key = 'n' + m.node + ':tc' + idx;
      var collapsible = compact.length > 120 || compact.indexOf('\n') !== -1;

      var boxCss = 'margin:4px 0;border:1px solid var(--dta-border);border-radius:6px;' +
        'background:var(--dta-card);overflow:hidden;max-width:100%';
      var nameEl = h('span', 'flex:none;font-family:monospace;font-size:11.5px;font-weight:600;color:var(--dta-accent)', name);

      if (!collapsible) {
        // short arguments — single static line, nothing to expand
        return h('div', boxCss,
          h('div', 'display:flex;align-items:center;gap:6px;padding:4px 8px;min-width:0', [
            h('span', 'flex:none;width:11px;text-align:center;font-size:9px;color:var(--dta-muted)', '⚙'),
            nameEl,
            compact ? h('span', 'font-family:monospace;font-size:11px;color:var(--dta-muted);overflow:hidden;' +
              'text-overflow:ellipsis;white-space:nowrap;flex:1;min-width:0', oneLine(compact, 110)) : null,
          ]));
      }

      var open = isOpen(key, false);
      var head = h('div', 'display:flex;align-items:center;gap:6px;padding:4px 8px;cursor:pointer;user-select:none;min-width:0', [
        triangle(open),
        nameEl,
        h('span', 'font-family:monospace;font-size:11px;color:var(--dta-muted);overflow:hidden;' +
          'text-overflow:ellipsis;white-space:nowrap;flex:1;min-width:0', gist || ''),
      ]);
      var box = h('div', boxCss, [head]);
      if (open) {
        box.appendChild(h('pre', 'margin:0;padding:6px 8px;border-top:1px solid var(--dta-border);' +
          'background:var(--dta-card2);font-family:monospace;font-size:11px;line-height:1.45;' +
          'white-space:pre-wrap;word-break:break-word;max-height:300px;overflow-y:auto;color:var(--dta-fg)', json));
      }
      head.addEventListener('click', function () { toggleKey(key, false); });
      return box;
    }

    // tool result: compact answer block; long output shows first ~3 lines + expand toggle
    function toolResultBlock(m) {
      var content = m.content || '';
      var key = 'n' + m.node + ':res';
      var lines = countLines(content);
      var long = lines > 3 || content.length > 300;
      var name = toolNameFromId(m.tool_call_id) || 'tool';
      var success = m.tool_success;

      var headKids = [];
      if (success === true) headKids.push(h('span', 'flex:none;font-size:10px;color:var(--dta-ok)', '✓'));
      else if (success === false) headKids.push(h('span', 'flex:none;font-size:10px;color:var(--dta-err)', '✗'));
      headKids.push(h('span', 'flex:none;font-family:monospace;font-size:11px;color:var(--dta-muted)', name));
      if (long) {
        headKids.push(h('span', 'flex:none;font-size:10px;color:var(--dta-muted);opacity:.7', t('linesCount', { n: lines })));
      }
      var head = h('div', 'display:flex;align-items:center;gap:6px;margin-bottom:1px', headKids);

      var borderColor = success === false ? 'var(--dta-err)' : 'var(--dta-border)';
      var box = h('div', 'margin:2px 0 8px 10px;padding-left:8px;border-left:2px solid ' + borderColor, [head]);

      if (!content) {
        box.appendChild(h('div', 'font-size:11px;font-style:italic;color:var(--dta-muted)', t('emptyResult')));
        return box;
      }

      var preCss = 'margin:2px 0;font-family:monospace;font-size:11px;line-height:1.45;color:var(--dta-muted);' +
        'white-space:pre-wrap;word-break:break-word';
      if (!long) {
        box.appendChild(h('pre', preCss, content));
        return box;
      }

      var open = isOpen(key, false);
      if (open) {
        box.appendChild(h('pre', preCss + ';max-height:340px;overflow-y:auto;background:var(--dta-card2);' +
          'border-radius:4px;padding:4px 6px;color:var(--dta-fg)', content));
      } else {
        var preview = firstLines(content, 3);
        if (preview.length > 400) preview = preview.slice(0, 400) + '…';
        box.appendChild(h('pre', preCss, preview));
      }
      var toggle = h('div', 'display:inline-flex;align-items:center;gap:4px;cursor:pointer;user-select:none;' +
        'font-size:11px;color:var(--dta-accent);margin-top:1px', [
        triangle(open),
        h('span', null, open ? t('hide') : t('showFull')),
      ]);
      toggle.addEventListener('click', function () { toggleKey(key, false); });
      box.appendChild(toggle);
      return box;
    }

    function assistantBlock(m) {
      var wrap = h('div', 'margin:6px 0');
      var empty = true;
      var th = thinkingBlock(m);
      if (th) { wrap.appendChild(th); empty = false; }
      if (m.content) {
        wrap.appendChild(h('div', 'font-size:13px;white-space:pre-wrap;word-break:break-word;padding:2px 0',
          m.content));
        empty = false;
      }
      if (m.tool_calls && m.tool_calls.length) {
        for (var i = 0; i < m.tool_calls.length; i++) {
          wrap.appendChild(toolCallBlock(m, m.tool_calls[i] || {}, i));
        }
        empty = false;
      }
      return empty ? null : wrap;
    }

    function msgNode(m) {
      var role = m.role || '';
      if (role === 'user') return userBlock(m);
      if (role === 'assistant') return assistantBlock(m);
      if (role === 'tool') return toolResultBlock(m);
      if (!m.content) return null;
      return h('div', 'margin:6px 0;font-size:12px;color:var(--dta-muted);white-space:pre-wrap', m.content);
    }

    function renderChat() {
      var a = state.agent;
      var msgs = state.messages || [];
      var back = h('button',
        'cursor:pointer;border:1px solid var(--dta-border);border-radius:6px;padding:2px 10px;' +
        'font-size:12px;background:transparent;color:var(--dta-fg)', t('back'));
      back.addEventListener('mouseenter', function () { back.style.background = 'var(--dta-hover)'; });
      back.addEventListener('mouseleave', function () { back.style.background = 'transparent'; });
      back.addEventListener('click', function () {
        state.view = 'list';
        state.agent = null;
        render();
      });

      var lastTs = msgs.length ? msgs[msgs.length - 1].ts : 0;
      var head = h('div',
        'flex:none;display:flex;align-items:center;gap:8px;padding:8px 12px;border-bottom:1px solid var(--dta-border)', [
        back,
        h('div', 'flex:1;min-width:0;font-size:12px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap',
          (a && (a.first_prompt || a.agent_id)) || ''),
        lastTs ? h('div', 'flex:none;font-size:11px;color:var(--dta-muted)', hhmm(lastTs)) : null,
      ]);

      var msgsBox = h('div', 'flex:1;min-height:0;overflow-y:auto;padding:8px 12px', null,
        { class: 'sv-scroll', 'data-view': 'chat' });
      if (!msgs.length) {
        var emptyBox = h('div', 'padding:20px;text-align:center;font-size:13px;color:var(--dta-muted)',
          state.daemonDead ? t('noDaemonConnection') : t('loading'));
        msgsBox.appendChild(emptyBox);
        if (state.daemonDead) {
          // no poller anymore — offer a manual way out of the dead state
          var retryChain = h('button',
            'cursor:pointer;border:1px solid var(--dta-border);border-radius:6px;padding:2px 10px;' +
            'margin-top:8px;font-size:12px;background:transparent;color:var(--dta-fg)', t('retry'));
          retryChain.addEventListener('mouseenter', function () { retryChain.style.background = 'var(--dta-hover)'; });
          retryChain.addEventListener('mouseleave', function () { retryChain.style.background = 'transparent'; });
          retryChain.addEventListener('click', function () {
            if (state.agent) {
              state.daemonDead = false;
              render();
              loadChain(state.agent, function () {
                if (state.view === 'chat') render();
              });
            }
          });
          msgsBox.appendChild(h('div', 'text-align:center;padding-bottom:12px', [retryChain]));
        }
      }
      for (var i = 0; i < msgs.length; i++) {
        var node = msgNode(msgs[i]);
        if (node) msgsBox.appendChild(node);
      }
      return h('div', 'display:flex;flex-direction:column;flex:1;min-height:0', [head, msgsBox]);
    }

    function render(mode) {
      if (dead) return;
      var st = capScroll();
      clearRoot();
      if (state.daemonDead && !state.agents.length && state.view === 'list') {
        root.appendChild(renderDaemonDead());
        return;
      }
      root.appendChild(state.view === 'chat' ? renderChat() : renderList());
      restoreScroll(st, mode || 'auto');
    }

    // ---------- sdk wiring ----------

    // push channel — subscribe before the initial snapshot so no update
    // can slip through the gap between list and subscribe
    ensureSubscription();

    if (sdkSession && typeof sdkSession.onSwitch === 'function') {
      try {
        var unSwitch = sdkSession.onSwitch(function (ns) {
          if (dead) return;
          currentSessionId = (ns && ns.id != null) ? ns.id : null;
          // the push filter reads currentSessionId live, so "re-subscribing the
          // filter" is just the reassignment above — the channel stays the same
          state.view = 'list';
          state.agent = null;
          state.messages = [];
          state.agents = [];
          detailsCache.session_id = null;
          detailsCache.agent_id = null;
          detailsCache.messages = [];
          clearRoot();
          root.appendChild(h('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)', t('loading')));
          loadList(function () {
            updateBadgeAndStatus();
            render();
          });
        });
        if (typeof unSwitch === 'function') unsubs.push(unSwitch);
      } catch (_) {}
    }

    if (sdkSession && typeof sdkSession.onVisibilityChange === 'function') {
      try {
        var unVis = sdkSession.onVisibilityChange(function (v) { tabVisible = !!v; });
        if (typeof unVis === 'function') unsubs.push(unVis);
      } catch (_) {}
    }

    if (sdkCommands && typeof sdkCommands.register === 'function') {
      try {
        var unCmd = sdkCommands.register('Alt+S', 'Focus Subagents tab', function () {
          // NOTE: real tab activation lives in the client shell and is not exposed
          // to plugins — this is a best-effort scaffold: scroll the container into
          // view and focus it, harmless when the host ignores everything.
          try {
            if (container && container.scrollIntoView) {
              container.scrollIntoView({ block: 'nearest' });
            }
            if (container && typeof container.focus === 'function') {
              if (!container.getAttribute('tabindex')) container.setAttribute('tabindex', '-1');
              container.focus();
            }
          } catch (_) {}
        });
        if (typeof unCmd === 'function') unsubs.push(unCmd);
      } catch (_) {}
    }

    // ---------- bootstrap ----------
    root.appendChild(h('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)', t('loading')));
    loadList(function () {
      updateBadgeAndStatus();
      render();
    });

    // cosmetic tick: keeps the relative timestamps ("N min ago") honest
    // now that nothing polls in the background — pure re-render, no data traffic
    timers.push(setInterval(function () {
      if (!dead) render();
    }, 30000));

    // ---------- 500ms data heartbeat ----------
    // pushes alone proved unreliable in practice, so the tab re-polls the
    // daemon twice a second — but re-renders ONLY when the fingerprint of the
    // visible data actually changed, so scroll position and selection survive

    function agentsFingerprint() {
      var parts = [];
      for (var i = 0; i < state.agents.length; i++) {
        var a = state.agents[i] || {};
        parts.push([a.agent_id, a.session_id, statusInfo(a).key, a.updated_at, a.n_messages].join(':'));
      }
      return parts.join('|');
    }

    // cheap non-cryptographic fold over a string — enough to detect content
    // changes, not a security boundary
    function foldString(hash, s) {
      for (var k = 0; k < s.length; k++) {
        hash = ((hash << 5) - hash + s.charCodeAt(k)) | 0;
      }
      return hash;
    }

    function messagesFingerprint() {
      var m = state.messages || [];
      // honest content hash over EVERY message: catches streaming appends,
      // intermediate edits and same-length replacements alike. Cost is a few
      // ms even for large chains — negligible at 2 polls/sec
      var h = m.length;
      for (var i = 0; i < m.length; i++) {
        var msg = m[i] || {};
        h = foldString(h, '\x01' + (msg.node || '') + '\x02' + (msg.role || '') +
          '\x03' + (msg.ts || '') + '\x04' + (msg.content || '') + '\x05' + (msg.thinking || ''));
        if (msg.tool_calls) {
          for (var j = 0; j < msg.tool_calls.length; j++) {
            var tc = msg.tool_calls[j] || {};
            // same accessors the renderer uses — the fingerprint covers exactly
            // what is visible on screen
            var argsJson = '';
            try { argsJson = JSON.stringify(tcArgs(tc)); } catch (_) {}
            h = foldString(h, '\x06' + tcName(tc) + '\x07' + argsJson);
          }
        }
      }
      return h;
    }

    var pollInFlight = false;
    timers.push(setInterval(function () {
      if (dead || pollInFlight) return;
      if (state.daemonDead) return; // auto-retry owns the recovery path
      if (tabVisible === false) return; // hidden tab — no traffic, pushes cover the badge
      if (!hasRpc()) return;
      pollInFlight = true;
      var finish = function () { pollInFlight = false; };
      if (state.view === 'chat' && state.agent) {
        var beforeChat = messagesFingerprint() + '#' + agentsFingerprint();
        loadChain(state.agent, function () {
          loadList(function () {
            finish();
            if (dead) return;
            if (messagesFingerprint() + '#' + agentsFingerprint() !== beforeChat) {
              updateBadgeAndStatus();
              if (state.view === 'chat') render();
            }
          });
        });
      } else {
        var beforeList = agentsFingerprint();
        loadList(function () {
          finish();
          if (dead) return;
          if (agentsFingerprint() !== beforeList) {
            updateBadgeAndStatus();
            if (state.view === 'list') render();
          }
        });
      }
    }, 500));

    // cleanup contract: returned function runs on unmount
    return function () {
      dead = true;
      timers.forEach(clearInterval);
      for (var i = 0; i < unsubs.length; i++) {
        try { unsubs[i](); } catch (_) {}
      }
      if (mo) { try { mo.disconnect(); } catch (_) {} }
      if (mq && mqHandler) {
        try {
          if (mq.removeEventListener) mq.removeEventListener('change', mqHandler);
          else if (mq.removeListener) mq.removeListener(mqHandler);
        } catch (_) {}
      }
      // leave no badge/status residue behind
      if (sdkTab) {
        try { if (typeof sdkTab.setStatus === 'function') sdkTab.setStatus('idle'); } catch (_) {}
        try { if (typeof sdkTab.setStatus === 'function') sdkTab.setStatus('idle'); } catch (_) {}
      }
    };
  }

  window.DevinTabAPI.registerTab({
    id: 'subagents-tab',
    title: 'Subagents',
    icon: ICON,
    mount: mount,
  });
})();
