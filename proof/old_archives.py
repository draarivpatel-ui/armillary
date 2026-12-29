"""Archives of v0.1.8, opened by main, 120 as it was, and the new code. All data is invented."""
import copy, json, os, re, shutil, sqlite3, subprocess, sys, tempfile, urllib.request
from concurrent.futures import ThreadPoolExecutor
OLD, MAIN, WAS, NEW = map(os.path.abspath, sys.argv[1:5])
S = 1798124400000
def get(url): return urllib.request.urlopen(url, timeout=30).read().decode()
GOOSE = get('https://raw.githubusercontent.com/aaif-goose/goose/v1.64.0/crates/goose/src/session/session_manager.rs')
OC = get('https://raw.githubusercontent.com/anomalyco/opencode/v2.7.0/packages/core/src/database/schema.gen.ts').replace('\\`', '`')
def goose_table(n): return re.search(r'CREATE TABLE IF NOT EXISTS %s \(.*?\n            \)' % n, GOOSE, re.S).group(0)
def oc_table(n): return re.search(r'CREATE TABLE `%s` \(.*?\n        \);' % n, OC, re.S).group(0)
def lane(b, home, arch, agent):
    r = subprocess.run([b, home, arch, agent], capture_output=True, text=True, timeout=120)
    assert r.returncode == 0, r.stderr[-3000:]
    d = json.loads(r.stdout)
    # A call without an id gets one made of the place of its file. Only that made up id is left out here.
    for s in d['sessions']:
        for m in s['messages']:
            for b in m['blocks']:
                if b.get('type') == 'tool_call' and b['native_id'] is None: b['call_id'] = ''
    return d
def put(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True); open(path, 'w').write(text)

def goose(home, stage):
    p = home + '/.local/share/goose/sessions/sessions.db'; new = not os.path.exists(p)
    os.makedirs(os.path.dirname(p), exist_ok=True); db = sqlite3.connect(p)
    def msg(i, s, role, content, t, shown='true'):
        db.execute('INSERT INTO messages (message_id, session_id, role, content_json, created_timestamp, metadata_json) VALUES (?,?,?,?,?,?)',
            (i, s, role, json.dumps(content), S // 1000 + t, '{"userVisible":%s,"agentVisible":true}' % shown))
    T = lambda t: [{'type': 'text', 'text': t}]
    if new:
        db.execute(goose_table('sessions')); db.execute(goose_table('messages'))
        for i, k in enumerate(['user', 'acp', 'scheduled', 'terminal', 'gateway', 'sub_agent', 'hidden']):
            db.execute('INSERT INTO sessions (id, name, session_type, working_dir, accumulated_input_tokens, accumulated_output_tokens, model_config_json) VALUES (?,?,?,?,?,?,?)',
                (k, 'Chat ' + k, k, '/w', 10 + i, 1, '{"model_name":"gpt-5"}'))
            msg(k + '1', k, 'user', T('ask ' + k), 1); msg(k + '2', k, 'assistant', T('answer ' + k), 2)
        msg('user2c', 'user', 'user', T('<turn-context> note'), 2, 'false')
        msg('user3', 'user', 'user', [{'type': 'image', 'data': 'aGVsbG8=', 'mimeType': 'image/png'}], 3)
        msg('user4', 'user', 'user', T('sum up') + [{'type': 'document', 'data': 'cGRm', 'mimeType': 'application/pdf', 'name': 'q3.pdf'}], 4)
        msg('user5', 'user', 'assistant', [{'type': 'error', 'kind': 'contextLengthExceeded', 'message': 'too long'}], 5)
    if stage:
        msg('user%d' % (5 + stage), 'user', 'user', T('more user %d' % stage), 5 + stage); msg('acp%d' % (2 + stage), 'acp', 'user', T('more acp %d' % stage), 5 + stage)
    db.commit(); db.close()

def opencode(home, stage):
    p = home + '/.local/share/opencode/opencode.db'; new = not os.path.exists(p)
    os.makedirs(os.path.dirname(p), exist_ok=True); db = sqlite3.connect(p)
    def msg(i, kind, seq, data):
        data['time'] = {'created': S + seq * 1000}
        db.execute('INSERT INTO session_message VALUES (?,?,?,?,?,?,?)', (i, 'ses_1', kind, seq, S + seq * 1000, S + seq * 1000, json.dumps(data)))
    if new:
        for t in ['session_v2', 'session_message', 'session_part']: db.execute(oc_table(t))
        db.execute('INSERT INTO session_v2 (id, project_id, slug, directory, title, version, tokens_input, tokens_output, model, time_created, time_updated) VALUES (?,?,?,?,?,?,?,?,?,?,?)',
            ('ses_1', 'p', 'a', '/w', 'New', '2.7.0', 10, 2, None, S, S))
        msg('msg_1', 'user', 0, {'text': 'hello'}); msg('msg_2', 'assistant', 1, {'content': [], 'model': {'id': 'gpt-5', 'providerID': 'openai'}})
        db.execute('INSERT INTO session_part VALUES (?,?,?,?,?,?,?,?)', ('msg_2', 'ses_1', 0, 'text', None, S, S, '{"type":"text","text":"hi there"}'))
        msg('msg_3', 'shell', 2, {'shellID': 'sh_1', 'command': 'pwd', 'status': 'exited', 'exit': 0, 'output': {'output': '/w\n', 'cursor': 3, 'size': 3, 'truncated': False}})
        msg('msg_4', 'user', 3, {'text': 'go on'})
        msg('msg_5', 'assistant', 4, {'content': [], 'model': {'id': 'gpt-5', 'providerID': 'openai'}, 'finish': 'error', 'error': {'type': 'provider.auth', 'message': 'bad key'}})
        msg('msg_6', 'user', 5, {'text': 'again'}); msg('msg_7', 'idle', 6, {'outcome': 'succeeded'})
    if stage: msg('msg_n%d' % stage, 'user', 6 + stage, {'text': 'more %d' % stage})
    db.commit(); db.close()

def crush(home, stage):
    p = home + '/.local/share/crush/crush.db'; new = not os.path.exists(p)
    os.makedirs(os.path.dirname(p), exist_ok=True); db = sqlite3.connect(p)
    def msg(i, role, parts): db.execute('INSERT INTO messages (id, session_id, role, parts, created_at, updated_at, model) VALUES (?,?,?,?,?,?,?)', ('m%d' % i, 's1', role, json.dumps([{'type': k, 'data': d} for k, d in parts]), S // 1000 + i, S // 1000 + i, '' if role == 'user' else 'gpt-5'))
    if new:
        db.execute("CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT NOT NULL, message_count INTEGER NOT NULL DEFAULT 0, prompt_tokens INTEGER NOT NULL DEFAULT 0, completion_tokens INTEGER NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0.0, updated_at INTEGER NOT NULL, created_at INTEGER NOT NULL)")
        db.execute("CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL, parts TEXT NOT NULL default '[]', model TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, finished_at INTEGER)")
        db.execute('INSERT INTO sessions VALUES (?,?,?,?,?,?,?,?,?)', ('s1', None, 'Fix', 5, 10, 5, 0, S // 1000, S // 1000))
        msg(1, 'user', [('text', {'text': 'look'}), ('binary', {'Path': '/w/shot.png', 'MIMEType': 'image/png', 'Data': 'aGVsbG8='})])
        msg(2, 'assistant', [('finish', {'reason': 'error', 'time': 1, 'message': 'Request timed out', 'details': 'No answer.'})])
        msg(3, 'user', [('text', {'text': 'Go on.', 'hidden': True})]); msg(4, 'assistant', [('text', {'text': 'half'}), ('finish', {'reason': 'content_filter', 'time': 1})])
    if stage: msg(4 + stage, 'user', [('text', {'text': 'more %d' % stage})])
    db.commit(); db.close()

META = '{"v":1,"op":"archive","sessionId":"%s","archivedAt":"2026-12-02T12:00:00.000Z"}\n'
CH = '/.qwen/projects/work/chats/'
def qwen_lines(sid, n):
    out = []
    for i in range(1, n + 1):
        u = i % 2
        out.append({'uuid': f'{sid}{i}', 'parentUuid': f'{sid}{i-1}' if i > 1 else None, 'sessionId': sid, 'timestamp': f'2026-12-01T12:00:{i:02}.000Z',
            'type': 'user' if u else 'assistant', 'cwd': '/w', 'version': '0.34.0', 'message': {'role': 'user' if u else 'model', 'parts': [{'text': f'{sid} words {i}'}]},
            **({} if u else {'model': 'qwen3', 'usageMetadata': {'promptTokenCount': 5, 'candidatesTokenCount': 1}})})
    return ''.join(json.dumps(l) + '\n' for l in out)
AA, BB = 'aaaaaaaa-1111-4222-8333-444455556666', 'bbbbbbbb-1111-4222-8333-444455556666'
def qwen(home, stage):
    put(home + CH + AA + '.jsonl', qwen_lines(AA, 4 + stage)); put(home + CH + 'archive/' + BB + '.jsonl', qwen_lines(BB, 3)); put(home + CH + 'archive/archive-meta.jsonl', META % BB)
def qwen_moved(home, stage):  # archived after the first import, taken out again with one more message
    a, b = home + CH + AA + '.jsonl', home + CH + 'archive/' + AA + '.jsonl'
    if stage == 0: put(a, qwen_lines(AA, 4))
    if stage == 1: os.makedirs(home + CH + 'archive'); os.rename(a, b); put(home + CH + 'archive/archive-meta.jsonl', META % AA)
    if stage == 2: os.rename(b, a); put(a, qwen_lines(AA, 5))
def qwen_both(home, stage):  # both copies, the older one archived
    put(home + CH + 'archive/' + AA + '.jsonl', qwen_lines(AA, 3)); put(home + CH + AA + '.jsonl', qwen_lines(AA, 4 + stage))

CX = 'rollout-2026-12-01T12-00-00-12345678-1234-4123-8123-123456789abc.jsonl'
def codex_lines(n, mode='legacy'):
    r = lambda t, kind, p: json.dumps({'timestamp': f'2026-12-01T12:00:{t:02}.000Z', 'type': kind, 'payload': p}) + '\n'
    sid = CX[28:64]
    out = [r(0, 'session_meta', {'id': sid, 'session_id': sid, 'timestamp': '2026-12-01T12:00:00.000Z', 'cwd': '/w', 'originator': 'codex_cli_rs', 'cli_version': '0.180.0', 'source': 'cli', 'model_provider': 'openai', 'history_mode': mode})]
    def said(t, role, text, pics=[]):
        if mode == 'legacy': out.append(r(t, 'event_msg', {'type': 'user_message', 'message': text, 'images': [], 'local_images': pics, 'text_elements': []} if role == 'user' else {'type': 'agent_message', 'message': text}))
        else: out.append(r(t, 'event_msg', {'type': 'item_completed', 'thread_id': sid, 'turn_id': 't', 'item': {'type': 'UserMessage' if role == 'user' else 'AgentMessage', 'id': 'm%d' % t, 'content': [{'type': 'text' if role == 'user' else 'Text', 'text': text}]}}))
    said(1, 'user', 'look', ['/w/a.png'])
    if mode == 'legacy': said(2, 'user', '', ['/w/b.png'])
    out.append(r(3, 'response_item', {'type': 'web_search_call', **({} if mode == 'legacy' else {'id': 'ws_1'}), 'status': 'completed', 'action': {'type': 'search', 'query': 'blue'}}))
    if mode != 'legacy': out.append(r(3, 'event_msg', {'type': 'item_completed', 'thread_id': sid, 'turn_id': 't', 'item': {'type': 'WebSearch', 'id': 'ws_1', 'query': 'blue', 'action': {'type': 'search', 'query': 'blue'}}}))
    said(4, 'assistant', 'It is blue.')
    for i in range(n): said(5 + i, 'user', 'more %d' % (i + 1))
    return ''.join(out)
def codex(home, stage): put(home + '/.codex/sessions/2026/12/01/' + CX, codex_lines(stage))
def codex_paginated(home, stage): put(home + '/.codex/sessions/2026/12/01/' + CX, codex_lines(stage, 'paginated'))
def codex_moved(home, stage):  # archived after the first import, taken out again with one more message
    a, b = home + '/.codex/sessions/2026/12/01/' + CX, home + '/.codex/archived_sessions/' + CX
    if stage == 0: put(a, codex_lines(0))
    if stage == 1 and os.path.exists(a): os.makedirs(os.path.dirname(b)); os.rename(a, b)
    if stage == 2: os.rename(b, a); put(a, codex_lines(1))

def codex_moved_before(home, stage): codex_moved(home, stage)  # v0.1.8 had read both places
def roo_task(d, stage):
    api, ui, t = [], [], 0
    def say(kind, text, at, **k): ui.append({'ts': S + at, 'type': 'say', 'say': kind, 'text': text, **k})
    say('text', 'read the file', 0)
    for i in range(2 + stage):
        base = i * 100000
        api.append({'role': 'user', 'content': [{'type': 'text', 'text': 'read the file'}] if i == 0 else [{'type': 'tool_result', 'tool_use_id': f'c{i-1}', 'content': f'result {i}'}], 'ts': S + base + 50})
        say('api_req_started', '{}', base + 60); say('reasoning', 'hm', base + 900)
        api.append({'role': 'assistant', 'content': [{'type': 'text', 'text': f'step {i}'}, {'type': 'tool_use', 'id': f'c{i}', 'name': 'read_file', 'input': {'path': 'a'}}], 'ts': S + base + 70000})
        say('text', f'step {i}', base + 60000); ui.append({'ts': S + base + 70000, 'type': 'ask', 'ask': 'tool', 'text': '{"tool":"readFile"}'})
    put(d + '/api_conversation_history.json', json.dumps(api)); put(d + '/ui_messages.json', json.dumps(ui))
    put(d + '/history_item.json', json.dumps({'id': 't1', 'number': 1, 'ts': ui[-1]['ts'], 'task': 'read the file', 'tokensIn': 10 * len(api), 'tokensOut': len(api), 'totalCost': 0, 'size': 1, 'workspace': '/w', 'mode': 'code'}))
ROO = '/.config/%s/User/globalStorage/rooveterinaryinc.roo-cline/tasks/t1'
def roo(home, stage): roo_task(home + ROO % 'Code', stage)
def roo_copy(home, stage): roo_task(home + ROO % 'Code', stage); roo_task(home + ROO % 'Cursor', 0)
def roo_copy2(home, stage): roo_task(home + ROO % 'Code', 0); roo_task(home + ROO % 'Cursor', stage)


def kilo(home, stage):
    p = home + '/.local/share/opencode/opencode.db'; k = home + '/.local/share/kilo/kilo.db'
    os.makedirs(os.path.dirname(p), exist_ok=True); os.makedirs(os.path.dirname(k), exist_ok=True)
    if os.path.exists(k): os.rename(k, p)
    opencode(home, stage); os.rename(p, k); shutil.rmtree(os.path.dirname(p))
def old_opencode_db(p, stage):
    new = not os.path.exists(p); os.makedirs(os.path.dirname(p), exist_ok=True); db = sqlite3.connect(p)
    def msg(i, s, role, text):
        t = S + i * 1000
        db.execute('INSERT INTO message VALUES (?,?,?,?,?)', ('msg_%s%d' % (s, i), s, t, t, json.dumps({'role': role, 'time': {'created': t}, 'modelID': 'gpt-5', 'tokens': {'input': 5, 'output': 1}})))
        db.execute('INSERT INTO part VALUES (?,?,?,?,?,?)', ('prt_%s%d' % (s, i), 'msg_%s%d' % (s, i), s, t, t, json.dumps({'type': 'text', 'text': text})))
    if new:
        db.execute('CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, slug TEXT, directory TEXT, title TEXT, version TEXT, time_created INTEGER, time_updated INTEGER)')
        db.execute('CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT)')
        db.execute('CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT)')
        for s in ('ses_a', 'ses_b'):
            db.execute('INSERT INTO session VALUES (?,?,?,?,?,?,?,?,?)', (s, 'p', None, s, '/w', 'Chat ' + s, '1.0', S, S))
            for i in range(1, 6): msg(i, s, 'user' if i % 2 else 'assistant', '%s words %d' % (s, i))
    if stage: msg(5 + stage, 'ses_a', 'user', 'ses_a more %d' % stage)
    db.commit(); db.close()
def opencode_v1(home, stage): old_opencode_db(home + '/.local/share/opencode/opencode.db', stage)
def kilo_v1(home, stage): old_opencode_db(home + '/.local/share/kilo/kilo.db', stage)

HC = 'id INTEGER PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT, tool_call_id TEXT, tool_calls TEXT, tool_name TEXT, timestamp REAL, active INTEGER, compacted INTEGER, message_uid TEXT, display_order INTEGER'
def hermes_db(home, rows, chats=('one', 'two'), replace=False):
    p = home + '/.hermes/state.db'; os.makedirs(os.path.dirname(p), exist_ok=True); to = p + '.new' if replace else p
    db = sqlite3.connect(to)
    db.executescript('CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, started_at REAL, ended_at REAL, model TEXT, title TEXT, input_tokens INTEGER, output_tokens INTEGER); CREATE TABLE IF NOT EXISTS messages (%s); DELETE FROM messages; DELETE FROM sessions;' % HC)
    for c in chats: db.execute('INSERT INTO sessions VALUES (?,?,NULL,?,?,10,1)', (c, S / 1000, 'm', 'Chat ' + c))
    for i, c, role, text, call, calls, active in rows:
        if c in chats: db.execute('INSERT INTO messages VALUES (?,?,?,?,?,?,NULL,?,?,0,?,NULL)', (i, c, role, text, call, calls, S / 1000 + i, active, 'uid%d' % i))
    db.commit(); db.execute('VACUUM'); db.close()
    if replace: os.link(p, p + '.gone%d' % len(os.listdir(os.path.dirname(p)))); os.rename(to, p)
def hermes_rows(n, back=()):
    out = []
    for i in range(1, n + 1):
        c = 'two' if i % 4 == 0 else 'one'; a = 0 if i in back else 1
        if i % 7 == 2: out.append((i, c, 'assistant', None, None, json.dumps([{'id': 'c%d' % i, 'type': 'function', 'function': {'name': 'read', 'arguments': '{"path":"p%d"}' % i}}]), a))
        elif i % 7 == 3: out.append((i, c, 'tool', 'result %d' % i, 'c%d' % (i - 1), None, a))
        else: out.append((i, c, 'user' if i % 2 else 'assistant', 'hermes words %d' % i, None, None, a))
    return out + [(100 + i, 'bulk', 'user', 'bulk %d ' % i + 'x' * 600, None, None, 1) for i in range(200)]
ALL = ('one', 'two', 'bulk')
def hermes(home, stage): hermes_db(home, hermes_rows(14 + stage), ALL)
def hermes_rewound(home, stage): hermes_db(home, hermes_rows(14 + stage, (13, 14) if stage else ()), ALL)
def hermes_smaller(home, stage): hermes_db(home, hermes_rows(14 + stage, (13, 14) if stage else ()), ALL if stage == 0 else ('one', 'two'))
def hermes_replaced(home, stage): hermes_db(home, hermes_rows(14 + stage, (10, 13) if stage else ()), ALL, stage > 0)
def hermes_older_copy(home, stage):  # rewound, then a copy from before that, then it goes on
    hermes_db(home, hermes_rows(14 + stage, (13, 14) if stage == 1 else ()), ALL, stage > 1)
def hermes_shown_again(home, stage): hermes_db(home, hermes_rows(14 + stage, (13, 14) if stage == 1 else ()), ALL)

def qwen_tree(home, order):
    out = []
    for i, parent in order:
        u = i % 2
        out.append({'uuid': 'q%d' % i, 'parentUuid': parent and 'q%d' % parent, 'sessionId': AA, 'timestamp': f'2026-12-01T12:00:{i:02}.000Z', 'type': 'user' if u else 'assistant', 'cwd': '/w', 'version': '0.34.0',
            'message': {'role': 'user' if u else 'model', 'parts': [{'text': 'qwen words %d' % i}]}, **({} if u else {'model': 'qwen3', 'usageMetadata': {'promptTokenCount': 5, 'candidatesTokenCount': 1}})})
    put(home + CH + AA + '.jsonl', ''.join(json.dumps(l) + '\n' for l in out))
Q = [(1, None), (2, 1), (3, 2), (4, 3)]
def qwen_rewound(home, stage): qwen_tree(home, Q + [(5, 2), (6, 5)][:stage * 2])
def qwen_rewound_twice(home, stage): qwen_tree(home, Q + [(5, 2), (6, 5)] + [(7, 4), (8, 7)][:max(0, stage) * 2])  # the last one goes on from the first way
def qwen_there_and_back(home, stage): qwen_tree(home, Q + [(5, 2), (6, 5), (7, 4), (8, 7), (9, 8)][:[0, 2, 4, 5][stage]])
def gemini(home, stage, rewind=False):
    T = lambda i: f'2026-12-01T12:00:{i:02}.000Z'
    lines = [{'sessionId': 's', 'projectHash': 'abc', 'startTime': T(0), 'lastUpdated': T(0), 'kind': 'main'}]
    def two(i):
        lines.append({'id': 'u%d' % i, 'timestamp': T(i), 'type': 'user', 'content': [{'text': 'gemini ask %d' % i}]})
        lines.append({'id': 'a%d' % i, 'timestamp': T(i), 'type': 'gemini', 'content': 'gemini answer %d' % i, 'thoughts': [], 'tokens': {'input': 10, 'output': 1, 'cached': 0, 'thoughts': 0, 'tool': 0, 'total': 11}, 'model': 'gemini-3-pro'})
    two(1); two(2)
    if stage and rewind: lines.append({'$rewindTo': 'u2'})
    for i in range(stage): two(3 + i)
    put(home + '/.gemini/tmp/abc/chats/session-2026-12-01T12-00-s.jsonl', ''.join(json.dumps(l) + '\n' for l in lines))
def gemini_rewound(home, stage): gemini(home, stage, True)

from collections import Counter
def words(d):
    # What is said, wherever it is stored. An empty text is what the old readers left of something they did not know. The time is not
    # part of it: Roo messages get a better one in pull request 123.
    def text(b): return b['text'].strip() if b['type'] == 'text' else json.dumps(b['output']).strip('"') if b['type'] == 'tool_result' else b.get('name') or b['type']
    return Counter((m['native_id'], text(b)) for s in d['sessions'] for m in s['messages'] for b in m['blocks'] if text(b) and b.get('name') != 'unknown')
def ids(d): return Counter((s['id'].replace('#taken-back', ''), m['native_id']) for s in d['sessions'] for m in s['messages'] if m['native_id'])
def show(d): return [(s['id'], s['in'], [b.get('text') or b.get('name') or b.get('output') or b['type'] for m in s['messages'] for b in m['blocks']][:14]) for s in d['sessions'] if s['id'] != 'bulk']
def case(c):
    agent, build, last = c; out, bad = [], []; t = tempfile.mkdtemp(); home = t + '/home'; os.makedirs(home); build(home, 0)
    before = lane(OLD, home, t + '/old.db', agent)
    if not words(before): bad.append('v0.1.8 read nothing')
    versions = {'main': MAIN, 'was': WAS, 'new': NEW}; said = {}
    for v in versions: shutil.copy(t + '/old.db', t + f'/{v}-late.db'); shutil.copy(t + '/old.db', t + f'/{v}.db')
    for stage in range(0, last + 1):
        if stage: build(home, stage)
        fresh = lane(NEW, home, t + f'/fresh{stage}.db', agent)
        for v, b in versions.items():
            # `late` is updated only when the file has already changed.
            for path in [v] + ([v + '-late'] if stage else []):
                d = lane(b, home, t + f'/{path}.db', agent); said.setdefault(v, {})[(stage, path != v)] = d; about = []
                if any(d['notices']): about.append('notices %s' % d['notices'])
                lost = words(before) - words(d); twice = [k for k, n in ids(d).items() if n > 1]; gone = words(fresh) - words(d)
                if lost: about.append('LOST from v0.1.8: %s' % sorted(map(str, lost))[:5])
                if twice: about.append('TWICE: %s' % twice[:5])
                if gone: about.append('NOT IN: %s' % sorted(map(str, gone))[:5])
                if about: out.append(f'  {path} stage {stage}: ' + '; '.join(about)); bad += [path] if v == 'new' else []
        if stage == last: out.append('  new: %s' % show(said['new'][(stage, False)]))
    return bool(bad), '%s %s (%s): %d messages from v0.1.8\n%s' % ('BAD' if bad else 'ok ', build.__name__, agent, sum(words(before).values()), '\n'.join(out))
# Kilo Code is not here: v0.1.8 did not read kilo.db.
H = 'hermes-agent-cli'
cases = [('crush', crush, 2), ('goose', goose, 2), ('opencode', opencode, 2), ('opencode', opencode_v1, 2), (H, hermes, 2), (H, hermes_rewound, 2), (H, hermes_smaller, 2), (H, hermes_replaced, 2), (H, hermes_older_copy, 3), (H, hermes_shown_again, 3),
    ('qwen-code', qwen, 2), ('qwen-code', qwen_rewound, 1), ('qwen-code', qwen_rewound_twice, 1), ('qwen-code', qwen_there_and_back, 3), ('gemini-cli', gemini, 2), ('gemini-cli', gemini_rewound, 2), ('codex-cli', codex, 2), ('roo-code', roo, 2), ('roo-code', roo_copy, 2)]
with ThreadPoolExecutor(4) as pool: results = list(pool.map(case, cases))
for _, text in results: print(text)
sys.exit(any(b for b, _ in results))
