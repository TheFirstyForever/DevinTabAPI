// === Subagents tab plugin for DevinTabAPI ===
// Self-contained: zero dependencies on Devin bundle internals.
// Data: localhost gateway (server/gateway.py, port 8792) wrapping extractor.py.
// Contract: window.DevinTabAPI.registerTab({id, title, icon, mount(container, context)})
// NOTE: the client enforces TrustedTypes CSP — NO innerHTML/DOMParser anywhere.
// Everything is built with createElement/textContent.
(function () {
  var GW = 'http://127.0.0.1:8792';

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
    if (key === 'running') return { key: key, label: 'активен', color: 'var(--dta-ok)', glow: true };
    if (key === 'stalled') return { key: key, label: 'завис', color: 'var(--dta-warn)', glow: false };
    return { key: 'done', label: 'завершён', color: 'var(--dta-muted)', glow: false };
  }

  function ago(v) {
    var ms = tsMs(v);
    if (!ms) return '';
    var d = Date.now() - ms;
    if (d < 0) d = 0;
    var min = Math.floor(d / 60000);
    if (min < 1) return 'только что';
    if (min < 60) return min + ' мин назад';
    var hr = Math.floor(min / 60);
    if (hr < 24) return hr + ' ч назад';
    return Math.floor(hr / 24) + ' дн назад';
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

  function applyTheme(root) {
    var theme = THEMES[detectTheme()] || THEMES.dark;
    root.className = 'dta-root ' + (detectTheme() === 'light' ? 'dta-theme-light' : 'dta-theme-dark');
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
      return args.todos.length + ' задач(а)';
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
    var sessionId = context.sessionId;
    var state = { view: 'list', agent: null, agents: [], messages: [], gwDead: false, expanded: {} };
    var dead = false;
    var timers = [];

    // persistent root: theme variables live here and are NOT recreated on re-renders,
    // so theme switching is flicker-free and cheap
    var root = h('div',
      'height:100%;width:100%;min-height:0;display:flex;flex-direction:column;' +
      'font-size:13px;line-height:1.5;color:var(--dta-fg);background:var(--dta-bg);overflow:hidden');
    applyTheme(root);
    container.appendChild(root);

    // live theme tracking: client flips classes on <html>/<body>, plus OS-level fallback
    var mo = null;
    try {
      mo = new MutationObserver(function () { if (!dead) applyTheme(root); });
      if (document.documentElement) {
        mo.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] });
      }
      if (document.body) {
        mo.observe(document.body, { attributes: true, attributeFilter: ['class'] });
      }
    } catch (_) { mo = null; }
    var mq = null, mqHandler = null;
    try {
      if (window.matchMedia) {
        mq = window.matchMedia('(prefers-color-scheme: dark)');
        mqHandler = function () { if (!dead) applyTheme(root); };
        if (mq.addEventListener) mq.addEventListener('change', mqHandler);
        else if (mq.addListener) mq.addListener(mqHandler);
      }
    } catch (_) { mq = null; }

    // ---------- collapse-state (survives the 5s re-render) ----------
    function isOpen(key, dflt) {
      return key in state.expanded ? state.expanded[key] : dflt;
    }
    function toggleKey(key, dflt) {
      state.expanded[key] = !isOpen(key, dflt);
      render('preserve');
    }

    // ---------- data ----------
    function loadList(cb) {
      fetch(GW + '/list').then(function (r) { return r.json(); }).then(function (d) {
        state.gwDead = false;
        var all = (d && d.agents) || [];
        var mine = all.filter(function (a) { return a.session_id === sessionId; });
        state.agents = mine.length ? mine : all;
        cb && cb();
      }).catch(function () {
        state.gwDead = true;
        cb && cb();
      });
    }

    function loadChain(agent, cb) {
      fetch(GW + '/chain?session=' + encodeURIComponent(agent.session_id) +
        '&agent=' + encodeURIComponent(agent.agent_id))
        .then(function (r) { return r.json(); }).then(function (d) {
          state.messages = (d && d.messages) || [];
          cb && cb();
        }).catch(function () {
          state.gwDead = true;
          cb && cb();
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
      // auto (polling tick): hold the bottom only if the user was already there
      else target = (state.view === 'chat' && st.atBottom) ? 'bottom' : st.top;
      if (target === null) return;
      applyScroll(box, target);
      // The scrollbox is rebuilt fresh every render: assigning scrollTop before
      // the browser's first layout pass clamps it back to 0, which is exactly why
      // polling refreshes visually jumped to the top. Re-apply across the next
      // frames so the position survives layout settling.
      var tries = 0;
      function again() {
        if (!box.isConnected) return;
        applyScroll(box, target);
        if (++tries < 4) requestAnimationFrame(again);
      }
      requestAnimationFrame(again);
    }

    // ---------- shared bits ----------
    function renderGatewayDead() {
      return h('div', 'display:flex;flex:1;align-items:center;justify-content:center;padding:24px;font-size:13px;color:var(--dta-muted)',
        h('div', 'max-width:420px;text-align:center', [
          h('div', 'font-weight:600;margin-bottom:8px;color:var(--dta-fg)', 'Шлюз данных не запущен'),
          h('div', null, 'Вкладке нужен локальный сервер, читающий переписку субагентов.'),
          h('div', 'margin-top:8px;font-family:monospace;font-size:12px;color:var(--dta-accent)',
            'py C:\\Users\\1\\devin-toolkit\\server\\gateway.py'),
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

    // ---------- list view ----------
    function agentCard(a) {
      var info = statusInfo(a);
      // running/stalled keep the round status dot; done shows a dimmed checkmark
      var glyph = info.key === 'done'
        ? h('span', 'width:8px;flex:none;font-size:10px;line-height:1;text-align:center;color:var(--dta-muted)', '✓')
        : statusDot(info.color, info.glow);
      var card = h('div',
        'cursor:pointer;border:1px solid var(--dta-border);border-radius:8px;padding:10px 12px;' +
        'margin-bottom:8px;background:var(--dta-card)', [
        h('div', 'display:flex;align-items:center;gap:8px;min-width:0', [
          glyph,
          h('span', 'font-weight:600;font-size:13px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1;min-width:0',
            a.first_prompt || a.agent_id),
        ]),
        h('div', 'font-size:11px;color:var(--dta-muted);margin-top:4px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap', [
          a.agent_id.slice(0, 8) + ' · сообщений: ' + a.n_messages +
          (a.updated_at ? ' · ' + ago(a.updated_at) : '') + ' · ',
          h('span', 'color:' + info.color + ';opacity:.8', info.label),
          (a.session_title && a.session_id !== sessionId ? ' · ' + a.session_title : ''),
        ]),
      ]);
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

    function renderList() {
      var box = h('div', 'flex:1;min-height:0;overflow-y:auto;padding:12px', null,
        { class: 'sv-scroll', 'data-view': 'list' });
      if (!state.agents.length) {
        box.appendChild(h('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)',
          state.gwDead ? 'Нет связи со шлюзом' : 'Нет запущенных субагентов'));
        return box;
      }
      var active = state.agents.filter(isActive);
      var done = state.agents.filter(function (a) { return !isActive(a); });
      if (active.length) {
        box.appendChild(sectionLabel('АКТИВНЫЕ', false));
        active.forEach(function (a) { box.appendChild(agentCard(a)); });
      }
      if (done.length) {
        box.appendChild(sectionLabel('ЗАВЕРШИВШИЕ', true));
        done.forEach(function (a) { box.appendChild(agentCard(a)); });
      }
      return box;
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
        h('span', 'font-size:11px;font-style:italic;font-weight:600;color:var(--dta-muted);flex:none', 'размышление'),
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
        headKids.push(h('span', 'flex:none;font-size:10px;color:var(--dta-muted);opacity:.7', lines + ' строк'));
      }
      var head = h('div', 'display:flex;align-items:center;gap:6px;margin-bottom:1px', headKids);

      var borderColor = success === false ? 'var(--dta-err)' : 'var(--dta-border)';
      var box = h('div', 'margin:2px 0 8px 10px;padding-left:8px;border-left:2px solid ' + borderColor, [head]);

      if (!content) {
        box.appendChild(h('div', 'font-size:11px;font-style:italic;color:var(--dta-muted)', '(пустой результат)'));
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
        h('span', null, open ? 'скрыть' : 'показать полностью'),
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
        'font-size:12px;background:transparent;color:var(--dta-fg)', '← назад');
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
        msgsBox.appendChild(h('div', 'padding:20px;text-align:center;font-size:13px;color:var(--dta-muted)',
          state.gwDead ? 'Нет связи со шлюзом' : 'загрузка…'));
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
      if (state.gwDead && !state.agents.length && state.view === 'list') {
        root.appendChild(renderGatewayDead());
        return;
      }
      root.appendChild(state.view === 'chat' ? renderChat() : renderList());
      restoreScroll(st, mode || 'auto');
    }

    function tick() {
      if (dead) return;
      if (state.view === 'chat' && state.agent) {
        loadChain(state.agent, function () { if (state.view === 'chat') render(); });
      } else {
        loadList(function () { if (state.view === 'list') render(); });
      }
    }

    root.appendChild(h('div', 'padding:24px;text-align:center;font-size:13px;color:var(--dta-muted)', 'загрузка…'));
    loadList(function () { render(); });
    timers.push(setInterval(tick, 5000));

    // cleanup contract: returned function runs on unmount
    return function () {
      dead = true;
      timers.forEach(clearInterval);
      if (mo) { try { mo.disconnect(); } catch (_) {} }
      if (mq && mqHandler) {
        try {
          if (mq.removeEventListener) mq.removeEventListener('change', mqHandler);
          else if (mq.removeListener) mq.removeListener(mqHandler);
        } catch (_) {}
      }
    };
  }

  window.DevinTabAPI.registerTab({
    id: 'subagents-tab',
    title: 'Subagents',
    icon: 'data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIyNCIgaGVpZ2h0PSIyNCIgdmlld0JveD0iMCAwIDI0IDI0IiBmaWxsPSJub25lIiBzdHJva2U9IiNmZmZmZmYiIHN0cm9rZS13aWR0aD0iMiI+PHBhdGggZD0iTTEyIDJ2MiIvPjxyZWN0IHg9IjciIHk9IjQiIHdpZHRoPSIxMCIgaGVpZ2h0PSI3IiByeD0iMiIvPjxwYXRoIGQ9Ik0xMCA3LjVoLjAxIi8+PHBhdGggZD0iTTE0IDcuNWguMDEiLz48cGF0aCBkPSJNMTIgMTF2NiIvPjxwYXRoIGQ9Ik01IDE3di0zaDE0djMiLz48cmVjdCB4PSIyLjUiIHk9IjE3IiB3aWR0aD0iNSIgaGVpZ2h0PSI1IiByeD0iMSIvPjxyZWN0IHg9IjkuNSIgeT0iMTciIHdpZHRoPSI1IiBoZWlnaHQ9IjUiIHJ4PSIxIi8+PHJlY3QgeD0iMTYuNSIgeT0iMTciIHdpZHRoPSI1IiBoZWlnaHQ9IjUiIHJ4PSIxIi8+PC9zdmc+',
    mount: mount,
  });
})();
