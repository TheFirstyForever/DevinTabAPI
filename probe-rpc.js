(async () => {
  // Replicate the runtime rpc flow live: open ws, capture every frame,
  // send invoke the way the runtime would, report the whole exchange.
  var log = [];
  return await new Promise(function (resolve) {
    var ws;
    try { ws = new WebSocket('ws://127.0.0.1:8793'); } catch (e) { resolve({ fatal: String(e) }); return; }
    var finished = false;
    function finish(extra) {
      if (finished) return; finished = true;
      try { ws.close(); } catch (_) {}
      resolve({ log: log, extra: extra || null });
    }
    setTimeout(function () { finish('timeout-8s'); }, 8000);
    ws.onopen = function () {
      log.push('OPEN');
      var frame = { jsonrpc: '2.0', id: 'fw-1', method: 'invoke',
        params: { tab: 'subagents-tab', method: 'subagents.list', params: { sessionId: 'trusted-citizen' } } };
      try { ws.send(JSON.stringify(frame)); log.push('SENT invoke'); }
      catch (e) { log.push('SEND-ERR ' + String(e)); }
    };
    ws.onerror = function () { log.push('ERROR-EVENT'); };
    ws.onclose = function (ev) { log.push('CLOSE code=' + ev.code); finish('closed'); };
    ws.onmessage = function (ev) {
      var parsed = null;
      try { parsed = JSON.parse(ev.data); } catch (_) {}
      if (parsed && parsed.method === 'hello') { log.push('HELLO tabs=' + JSON.stringify(parsed.params && parsed.params.tabs)); return; }
      if (parsed && parsed.id === 'fw-1') {
        var n = parsed.result && parsed.result.agents ? parsed.result.agents.length : -1;
        log.push('INVOKE-RESPONSE agents=' + n + (parsed.error ? ' err=' + JSON.stringify(parsed.error) : ''));
        finish('got-response');
        return;
      }
      log.push('FRAME ' + String(ev.data).slice(0, 120));
    };
  });
})()
