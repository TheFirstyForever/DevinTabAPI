// Hello World tab — minimal DevinTabAPI plugin example.
// Drop this file into plugins/hello-world-tab/ next to the patcher,
// re-run `py core/patch.py --apply`, then fully restart Devin Desktop.
//
// IMPORTANT: the client enforces TrustedTypes CSP — innerHTML and any other
// HTML parsing is hard-blocked. Build UI with createElement/textContent only.
(function () {
  window.DevinTabAPI.registerTab({
    id: 'hello',
    title: 'Hello Tab',

    mount: function (container, context) {
      var el = document.createElement('div');
      el.style.cssText = 'padding:24px;font-size:14px;line-height:1.6';

      var head = document.createElement('b');
      head.textContent = 'Hello from DevinTabAPI!';
      el.appendChild(head);
      el.appendChild(document.createElement('br'));

      var info = document.createElement('span');
      info.textContent = 'session: ' + (context.session.id || '?') +
        ' · mode: ' + context.session.mode;
      el.appendChild(info);
      el.appendChild(document.createElement('br'));

      var themeLine = document.createElement('span');
      themeLine.textContent = 'theme: ' + context.ui.theme;
      el.appendChild(themeLine);
      container.appendChild(el);

      var offTheme = context.ui.onThemeChange(function (theme) {
        themeLine.textContent = 'theme: ' + theme;
      });
      context.tab.setStatus('running');
      context.ui.showToast('Hello tab mounted', 'success');

      return function () {          // cleanup on unmount
        offTheme();
        el.remove();
      };
    },
  });
})();
