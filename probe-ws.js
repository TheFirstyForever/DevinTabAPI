(async () => {
  var out = {};
  // 1. Can the renderer open a WebSocket to the daemon at all? (CSP check)
  out.wsTest = await new Promise(function (resolve) {
    try {
      var ws = new WebSocket('ws://127.0.0.1:8793');
      var done = false;
      var to = setTimeout(function () { if (!done) { done = true; resolve('timeout-3s'); } }, 3000);
      ws.onopen = function () { if (!done) { done = true; clearTimeout(to); ws.close(); resolve('OPEN'); } };
      ws.onerror = function () { if (!done) { done = true; clearTimeout(to); resolve('ERROR'); } };
    } catch (e) { resolve('EXCEPTION: ' + String(e)); }
  });
  // 2. CSP of the page
  var meta = document.querySelector('meta[http-equiv*="Content-Security-Policy"]');
  out.cspMeta = meta ? meta.getAttribute('content').slice(0, 400) : 'no-meta-csp';
  // 3. Is DevinTabAPI alive?
  out.dta = typeof window.DevinTabAPI;
  out.dtaKeys = window.DevinTabAPI ? Object.keys(window.DevinTabAPI) : [];
  return out;
})()
