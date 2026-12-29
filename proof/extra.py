import json, os, shutil, sys, tempfile
sys.argv = [sys.argv[0]] + sys.argv[1:4]
src = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'son_replaced.py')).read().split('pic = [')[0]
exec(src)
def put(p, lines, mode='w'):
    os.makedirs(os.path.dirname(p), exist_ok=True); open(p, mode).write(''.join(json.dumps(l) + '\n' for l in lines))
def has(d, w): return json.dumps([s['messages'] for s in d['sessions']]).count(w)
def codes(d): return sorted(set(n.split(':')[0] for n in d['notices']))
def clone(t, name):
    a = t + '/%s.db' % name
    for x in ('', '-wal', '-shm'):
        if os.path.exists(t + '/old.db' + x): shutil.copy(t + '/old.db' + x, a + x)
    return a
# A: a second, untouched chat
t = tempfile.mkdtemp(dir=os.environ['CASEDIR']); home = t + '/home'; os.makedirs(home)
goose([('user', T('hello')), ('user', [{'type': 'image', 'data': 'aGVsbG8=', 'mimeType': 'image/png'}])], other=True)(home)
lane(OLD, home, t + '/old.db', 'goose'); new_identity(home + GP)
c = db(home + GP); gmsg(c, 'x', '2', 'user', T('OTHERCHAT'), 200); c.commit(); c.close()
for label, b in (('main', MAIN), ('branch', NEW)):
    d = lane(b, home, clone(t, label), 'goose'); print('A other chat gets its new message:', label, has(d, 'OTHERCHAT'), codes(d))
# B: Open Interpreter, v0.1.8 archive then the branch
SID = '12345678-1234-4123-8123-123456789abc'
NAME = 'rollout-2026-12-01T12-00-00-%s.jsonl' % SID
def r(n, kind, p, **k): return {'timestamp': '2026-12-01T12:00:%02d.000Z' % n, 'type': kind, 'payload': p, **k}
def oi(more):
    meta = r(0, 'session_meta', {'id': SID, 'session_id': SID, 'timestamp': '2026-12-01T12:00:00.000Z', 'cwd': '/w', 'originator': 'codex_cli_rs', 'cli_version': '0.0.71', 'source': 'cli', 'model_provider': 'openai'})
    said = lambda n, who, t: r(n, 'event_msg', {'type': who + '_message', 'message': t})
    return [meta, said(1, 'user', 'look'), r(2, 'response_item', {'type': 'web_search_call', 'status': 'completed', 'action': {'type': 'search', 'query': 'blue'}}),
            said(3, 'agent', 'It is blue.')] + [said(4 + i, 'user', 'more%d' % i) for i in range(more)]
for moved in (False, True):
    t = tempfile.mkdtemp(dir=os.environ['CASEDIR']); home = t + '/home'
    a = home + '/.openinterpreter/sessions/2026/12/01/' + NAME; b_ = home + '/.openinterpreter/archived_sessions/' + NAME
    put(a, oi(0)); before = lane(OLD, home, t + '/old.db', 'open-interpreter')
    if moved: os.makedirs(os.path.dirname(b_)); os.rename(a, b_); a = b_
    put(a, oi(1))
    up = lane(NEW, home, clone(t, 'up'), 'open-interpreter'); fresh = lane(NEW, home, t + '/fresh.db', 'open-interpreter')
    print('B open interpreter moved=%s: v0.1.8 sessions=%d; upgraded==fresh %s; look=%d blue=%d more0=%d search=%d %s' % (moved, len(before['sessions']),
        up['sessions'] == fresh['sessions'] or [len(s['messages']) for s in up['sessions']], has(up, '"look"'), has(up, 'It is blue.'), has(up, 'more0'), has(up, 'web_search_call'), codes(up)))
# C: a forked Codex thread whose parent is deleted after v0.1.8 read both
P, F = SID, '12345678-1234-4123-8123-123456789def'
def meta(i, o, **k):
    return r(o, 'session_meta', {'id': i, 'session_id': i, 'timestamp': '2026-12-01T12:00:%02d.000Z' % o, 'cwd': '/work', 'originator': 'codex_cli_rs', 'cli_version': '0.180.0', 'source': 'cli', 'model_provider': 'openai', 'history_mode': 'paginated', **k}, ordinal=o)
def item(i, o, text): return r(o, 'event_msg', {'type': 'item_completed', 'thread_id': i, 'turn_id': 't', 'item': {'type': 'UserMessage', 'id': 'm%d' % o, 'content': [{'type': 'text', 'text': text, 'text_elements': []}]}}, ordinal=o)
def search(o): return r(o, 'response_item', {'type': 'web_search_call', 'id': 'ws%d' % o, 'status': 'completed', 'action': {'type': 'search', 'query': 'blue'}}, ordinal=o)
for with_search in (False, True):
    t = tempfile.mkdtemp(dir=os.environ['CASEDIR']); home = t + '/home'; d_ = home + '/.codex/sessions/2026/12/01/'
    pp = d_ + NAME; fp = d_ + NAME.replace(P, F)
    put(pp, [meta(P, 0), item(P, 1, 'parent one'), item(P, 2, 'parent two')])
    base = {'thread_id': P, 'end_ordinal_exclusive': 3, 'end_byte_offset': os.path.getsize(pp)}
    put(fp, [meta(F, 3, forked_from_id=P, history_base=base), item(F, 4, 'child asks')] + ([search(5)] if with_search else []) + [item(F, 6, 'child ends')])
    before = lane(OLD, home, t + '/old.db', 'codex-cli')
    print('C v0.1.8 rows per thread', sorted(len(s['messages']) for s in before['sessions']))
    os.remove(pp); put(fp, [item(F, 7, 'MORE1')], 'a')
    for label, b in (('main', MAIN), ('branch', NEW)):
        d = lane(b, home, clone(t, label), 'codex-cli')
        print('C fork, search in child=%s:' % with_search, label, 'new message in', has(d, 'MORE1'), codes(d))
