"""python3 -I replaced.py OLD MAIN NEW: v0.1.8 archive, then the agent's database gets a new file identity."""
import json, os, shutil, sqlite3, subprocess, sys, tempfile
OLD, MAIN, NEW = map(os.path.abspath, sys.argv[1:4])
S = 1798124400000
FLAT = lambda n: sum(n, [])  # this lane gives the notices of each of its two imports
def lane(b, home, arch, agent):
    r = subprocess.run([b, home, arch, agent], capture_output=True, text=True, timeout=120)
    assert r.returncode == 0, r.stderr[-3000:]
    d = json.loads(r.stdout); d['notices'] = FLAT(d['notices']); return d
def new_identity(p):
    shutil.copy2(p, p + '.tmp'); os.rename(p, p + '.gone'); os.rename(p + '.tmp', p); os.remove(p + '.gone')
def db(p):
    os.makedirs(os.path.dirname(p), exist_ok=True); return sqlite3.connect(p)
T = lambda t: [{'type': 'text', 'text': t}]
# goose
GP = '/.local/share/goose/sessions/sessions.db'
def gmsg(c, i, s, role, content, t, shown='true'):
    c.execute('INSERT INTO messages (message_id, session_id, role, content_json, created_timestamp, metadata_json) VALUES (?,?,?,?,?,?)',
        (i, s, role, json.dumps(content), S // 1000 + t, '{"userVisible":%s,"agentVisible":true}' % shown))
def goose(msgs, other=False):
    def build(home):
        c = db(home + GP)
        c.execute("CREATE TABLE sessions (id TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', session_type TEXT NOT NULL DEFAULT 'user', working_dir TEXT NOT NULL, created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP)")
        c.execute("CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, message_id TEXT, session_id TEXT NOT NULL, role TEXT NOT NULL, content_json TEXT NOT NULL, created_timestamp INTEGER NOT NULL, metadata_json TEXT)")
        c.execute("INSERT INTO sessions (id, name, working_dir) VALUES ('1','Chat','/w')")
        for n, m in enumerate(msgs): gmsg(c, 'm%d' % n, '1', m[0], m[1], n, *m[2:])
        if other:
            c.execute("INSERT INTO sessions (id, name, working_dir) VALUES ('2','Old','/w')"); gmsg(c, 'o1', '2', 'user', T('old question'), 1)
        c.commit(); c.close()
    return build
def goose_more(n):
    def f(home):
        c = db(home + GP); gmsg(c, 'more%d' % n, '1', 'user', T('MORE %d' % n), 100 + n); c.commit(); c.close()
    return f
def goose_delete(home):
    c = db(home + GP); c.execute("DELETE FROM messages WHERE session_id='2'"); c.execute("DELETE FROM sessions WHERE id='2'"); c.commit(); c.close()
# crush
CP = '/.local/share/crush/crush.db'
def cmsg(c, i, role, parts):
    c.execute('INSERT INTO messages (id, session_id, role, parts, created_at, updated_at, model) VALUES (?,?,?,?,?,?,?)', ('m%d' % i, 's1', role, json.dumps([{'type': k, 'data': d} for k, d in parts]), S // 1000 + i, S // 1000 + i, '' if role == 'user' else 'gpt-5'))
def crush(msgs):
    def build(home):
        c = db(home + CP)
        c.execute("CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT NOT NULL, message_count INTEGER NOT NULL DEFAULT 0, prompt_tokens INTEGER NOT NULL DEFAULT 0, completion_tokens INTEGER NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0.0, updated_at INTEGER NOT NULL, created_at INTEGER NOT NULL)")
        c.execute("CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL, parts TEXT NOT NULL default '[]', model TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, finished_at INTEGER)")
        c.execute('INSERT INTO sessions VALUES (?,?,?,?,?,?,?,?,?)', ('s1', None, 'Fix', 3, 10, 5, 0, S // 1000, S // 1000))
        for n, (role, parts) in enumerate(msgs): cmsg(c, n + 1, role, parts)
        c.commit(); c.close()
    return build
def crush_more(n):
    def f(home):
        c = db(home + CP); cmsg(c, 50 + n, 'user', [('text', {'text': 'MORE %d' % n})]); c.commit(); c.close()
    return f
# opencode 2
OP = '/.local/share/opencode/opencode.db'
def omsg(c, i, kind, seq, data, ses='ses_1'):
    data['time'] = {'created': S + seq * 1000}
    c.execute('INSERT INTO session_message VALUES (?,?,?,?,?,?,?)', (i, ses, kind, seq, S + seq * 1000, S + seq * 1000, json.dumps(data)))
ANS = lambda t: {'content': [{'type': 'text', 'text': t}], 'model': {'id': 'gpt-5'}}
SH = {'shellID': 'sh_1', 'command': 'pwd', 'status': 'exited', 'output': {'output': '/w\n'}}
ERR = {'content': [], 'model': {'id': 'gpt-5'}, 'finish': 'error', 'error': {'type': 'provider.auth', 'message': 'bad key'}}
def opencode(msgs):
    def build(home):
        c = db(home + OP)
        c.execute('CREATE TABLE session_v2 (id TEXT PRIMARY KEY, directory TEXT, title TEXT, time_created INTEGER, time_updated INTEGER)')
        c.execute('CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT)')
        for s in ('ses_1', 'ses_2'): c.execute('INSERT INTO session_v2 VALUES (?,?,?,?,?)', (s, '/w', s, S, S))
        for n, (kind, data) in enumerate(msgs): omsg(c, 'msg_%d' % n, kind, n, dict(data))
        omsg(c, 'msg_old', 'user', 0, {'text': 'old question'}, 'ses_2')
        c.commit(); c.close()
    return build
def opencode_more(n):
    def f(home):
        c = db(home + OP); omsg(c, 'msg_more%d' % n, 'user', 100 + n, {'text': 'MORE %d' % n}); c.commit(); c.close()
    return f
def opencode_delete(home):
    c = db(home + OP); c.execute("DELETE FROM session_message WHERE session_id='ses_2'"); c.execute("DELETE FROM session_v2 WHERE id='ses_2'"); c.commit(); c.close()

pic = [{'type': 'image', 'data': 'aGVsbG8=', 'mimeType': 'image/png'}]
gerr = [{'type': 'error', 'kind': 'other', 'message': 'boom'}]
goose_plain = [('user', T('hello')), ('assistant', T('hi'))]
fail = ('finish', {'reason': 'error', 'time': 1, 'message': 'timed out'})
CASES = [
 ('goose', 'picture-only message, database replaced', goose(goose_plain + [('user', pic), ('assistant', T('a cat'))]), [], GP, goose_more),
 ('goose', 'error answer, database replaced', goose(goose_plain + [('user', T('go')), ('assistant', gerr)]), [], GP, goose_more),
 ('goose', 'CONTROL hidden note, database replaced', goose(goose_plain + [('user', T('<turn-context>'), 'false')], other=True), [], GP, goose_more),
 ('goose', 'hidden note, another chat deleted, database replaced', goose(goose_plain + [('user', T('<turn-context>'), 'false')], other=True), [goose_delete], GP, goose_more),
 ('crush', 'failed answer, database replaced', crush([('user', [('text', {'text': 'look'})]), ('assistant', [fail])]), [], CP, crush_more),
 ('crush', 'CONTROL words with attached file, database replaced', crush([('user', [('text', {'text': 'look'}), ('binary', {'Path': '/w/a.png', 'MIMEType': 'image/png'})]), ('assistant', [('text', {'text': 'ok'})])]), [], CP, crush_more),
 ('opencode', 'CONTROL ! command, database replaced', opencode([('user', {'text': 'hello'}), ('shell', SH), ('assistant', ANS('hi'))]), [], OP, opencode_more),
 ('opencode', '! command, another chat deleted, database replaced', opencode([('user', {'text': 'hello'}), ('shell', SH), ('assistant', ANS('hi'))]), [opencode_delete], OP, opencode_more),
 ('opencode', 'failed answer, another chat deleted, database replaced', opencode([('user', {'text': 'hello'}), ('assistant', ERR), ('user', {'text': 'again'}), ('assistant', ANS('hi'))]), [opencode_delete], OP, opencode_more),
]
for agent, name, build, extra, path, more in CASES:
    t = tempfile.mkdtemp(dir=os.environ.get('CASEDIR')); home = t + '/home'; os.makedirs(home)
    build(home); before = lane(OLD, home, t + '/old.db', agent)
    for f in extra: f(home)
    new_identity(home + path); more(1)(home)
    for label, b in (('v0.1.8', OLD), ('main', MAIN), ('branch', NEW)):
        a = t + '/%s.db' % label; shutil.copy(t + '/old.db', a)
        for x in ('-wal', '-shm'):
            if os.path.exists(t + '/old.db' + x): shutil.copy(t + '/old.db' + x, a + x)
        first = lane(b, home, a, agent)
        more(2)(home); second = lane(b, home, a, agent)
        c = db(home + path); c.execute("DELETE FROM messages WHERE " + ("message_id='more2'" if agent == 'goose' else "id='m52'") if agent != 'opencode' else "DELETE FROM session_message WHERE id='msg_more2'"); c.commit(); c.close()
        has = lambda d, w: any(w in json.dumps(s['messages']) for s in d['sessions'])
        codes = sorted(set(n.split(':')[0] for n in second['notices']))
        print('%-10s %-55s %-7s MORE1=%s MORE2=%s notices=%s' % (agent, name, label, has(first, 'MORE 1'), has(second, 'MORE 2'), codes), flush=True)
        if codes and label == 'branch':
            for n in second['notices'][:3]: print('      ', n[:260])
    shutil.rmtree(t)
