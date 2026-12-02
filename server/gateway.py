#!/usr/bin/env python3
"""server.py — локальный шлюз данных субагентов для нативной вкладки Subagents.

Тонкая обёртка над extractor.py: читает sessions.db, отдаёт JSON по HTTP.
Только localhost. CORS открыт (renderer Devin Desktop — браузерный контекст).

Эндпоинты:
  GET /list              — список субагентов всех сессий (пасsthrough extractor list)
  GET /chain?agent=ID    — полный диалог одного субагента (extractor chain ID)
  GET /chain?agent=ID&session=SID — то же с фильтром по сессии
  GET /ping              — {"ok":true} для проверки живости

Запуск: py server.py [порт]   (по умолчанию 8792)
"""
import json
import subprocess
import sys
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

try:
    sys.stdout.reconfigure(encoding='utf-8')
except Exception:
    pass  # pythonw.exe: stdout may be None — headless mode, no console output

HERE = os.path.dirname(os.path.abspath(__file__))
EXTRACTOR = os.path.join(HERE, 'extractor.py')
DEFAULT_PORT = 8792


def run_extractor(args):
    """Запуск extractor.py, возвращает (ok, данные-или-ошибка)."""
    try:
        proc = subprocess.run(
            [sys.executable, EXTRACTOR] + args,
            capture_output=True, timeout=60, cwd=HERE,
        )
        out = proc.stdout.decode('utf-8', errors='replace').strip()
        if proc.returncode != 0:
            err = proc.stderr.decode('utf-8', errors='replace').strip()
            return False, {'error': err or out or f'exit {proc.returncode}'}
        return True, json.loads(out)
    except json.JSONDecodeError as e:
        return False, {'error': f'bad json from extractor: {e}', 'raw': out[:2000]}
    except Exception as e:
        return False, {'error': str(e)}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass  # тишина в консоли

    def _send(self, code, obj):
        body = json.dumps(obj, ensure_ascii=False).encode('utf-8')
        self.send_response(code)
        self.send_header('Content-Type', 'application/json; charset=utf-8')
        self.send_header('Access-Control-Allow-Origin', '*')
        self.send_header('Access-Control-Allow-Methods', 'GET, OPTIONS')
        self.send_header('Access-Control-Allow-Headers', '*')
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(body)

    def do_OPTIONS(self):
        self._send(200, {})

    def do_GET(self):
        u = urlparse(self.path)
        q = parse_qs(u.query)
        if u.path == '/icon.png':
            # иконка вкладки Subagents — бинарная раздача для renderer-процесса,
            # который не может читать file:// из-за CSP
            icon = os.path.join(HERE, '..', 'plugins', 'subagents-tab', 'icon.png')
            try:
                with open(icon, 'rb') as f:
                    body = f.read()
                self.send_response(200)
                self.send_header('Content-Type', 'image/png')
                self.send_header('Access-Control-Allow-Origin', '*')
                self.send_header('Cache-Control', 'no-store')
                self.end_headers()
                self.wfile.write(body)
            except Exception:
                self.send_response(404)
                self.end_headers()
            return
        if u.path == '/ping':
            self._send(200, {'ok': True})
            return
        if u.path == '/list':
            # фильтрация по сессии — на стороне клиента (extractor list отдаёт session_id)
            ok, data = run_extractor(['list'])
            self._send(200 if ok else 500, data)
            return
        if u.path == '/chain':
            # extractor CLI: chain <session> <agent> — оба обязательны
            agent = q.get('agent', [None])[0]
            session = q.get('session', [None])[0]
            if not agent or not session:
                self._send(400, {'error': 'agent and session params required'})
                return
            ok, data = run_extractor(['chain', session, agent])
            self._send(200 if ok else 500, data)
            return
        self._send(404, {'error': 'unknown endpoint'})


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_PORT
    srv = ThreadingHTTPServer(('127.0.0.1', port), Handler)
    print(f'subagent-gateway listening on http://127.0.0.1:{port}')
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == '__main__':
    main()
