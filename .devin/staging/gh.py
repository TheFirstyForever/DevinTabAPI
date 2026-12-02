# GitHub API helper — token comes from the local git credential store and is never printed.
import subprocess, json, sys, urllib.request, os, mimetypes

def token():
    p = subprocess.run(['git', 'credential', 'fill'],
        input='protocol=https\nhost=github.com\n\n', capture_output=True, text=True, timeout=15)
    for line in p.stdout.splitlines():
        if line.startswith('password='):
            return line[len('password='):]
    raise SystemExit('no git credential for github.com')

def api(method, path, payload=None, host='api.github.com', raw=None, ctype='application/json'):
    url = 'https://' + host + path
    data = raw if raw is not None else (json.dumps(payload).encode() if payload is not None else None)
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header('Authorization', 'Bearer ' + token())
    req.add_header('Accept', 'application/vnd.github+json')
    req.add_header('Content-Type', ctype)
    req.add_header('User-Agent', 'devintab-release-tool')
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            body = r.read()
            return r.status, json.loads(body) if body else {}
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b'{}')

cmd = sys.argv[1] if len(sys.argv) > 1 else ''
if cmd == 'repos':
    st, r = api('GET', '/users/TheFirstyForever/repos?per_page=30')
    for x in r if isinstance(r, list) else []:
        print(x['name'], '|', (x.get('description') or '')[:60], '| topics:', ','.join(x.get('topics') or []))
elif cmd == 'topics':
    repo, tags = sys.argv[2], sys.argv[3].split(',')
    st, r = api('PUT', '/repos/' + repo + '/topics', {'names': tags})
    print('topics-set status', st, '->', ','.join(r.get('names', []))[:200] if st == 200 else str(r)[:200])
elif cmd == 'mkrelease':
    repo, tag, name = sys.argv[2], sys.argv[3], sys.argv[4]
    body = open(sys.argv[5], encoding='utf-8').read() if len(sys.argv) > 5 else ''
    st, r = api('POST', '/repos/' + repo + '/releases',
        {'tag_name': tag, 'name': name, 'body': body, 'draft': False, 'prerelease': False})
    print('release status', st, 'id', r.get('id'), 'upload_url', (r.get('upload_url') or '')[:40] if st in (200,201) else str(r)[:200])
    if st in (200, 201):
        print('RID=' + str(r['id']))
elif cmd == 'upload':
    repo, rid, path = sys.argv[2], sys.argv[3], sys.argv[4]
    fname = os.path.basename(path)
    ct = mimetypes.guess_type(fname)[0] or 'application/octet-stream'
    st, r = api('POST', '/repos/' + repo + '/releases/' + rid + '/assets?name=' + fname,
        host='uploads.github.com', raw=open(path, 'rb').read(), ctype=ct)
    print('upload', fname, 'status', st, 'size', r.get('size') if st in (200,201) else str(r)[:150])
else:
    print('usage: gh.py repos | topics <o/r> <csv> | mkrelease <o/r> <tag> <name> [bodyfile] | upload <o/r> <rid> <file>')
