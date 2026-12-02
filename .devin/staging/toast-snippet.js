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
