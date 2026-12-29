"""python3 replaced_more.py OLD NAME=LANE...: v0.1.8 archives of a shared database that was then replaced or got smaller.
The builders of the messages are those of the review (son_replaced.py). All data is invented."""
import json, os, shutil, sqlite3, sys, tempfile
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
argv = sys.argv; sys.argv = argv[:2] + [argv[1]] * 2
exec(open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'son_replaced.py')).read().split('pic = [')[0])
FLAT = lambda n: n
V = [a.split('=') for a in argv[2:]]; OLD = os.path.abspath(argv[1])
pic = [{'type': 'image', 'data': 'aGVsbG8=', 'mimeType': 'image/png'}]; gerr = [{'type': 'error', 'kind': 'other', 'message': 'boom'}]
fail = ('finish', {'reason': 'error', 'time': 1, 'message': 'timed out'})
C = {  # the chat that is read better now
 'goose picture': ('goose', [('user', T('hello')), ('assistant', T('hi')), ('user', pic), ('assistant', T('a cat'))]),
 'goose error': ('goose', [('user', T('hello')), ('assistant', gerr), ('user', T('go'))]),
 'goose hidden': ('goose', [('user', T('hello')), ('user', T('<turn-context>'), 'false'), ('assistant', T('hi'))]),
 'crush failed': ('crush', [('user', [('text', {'text': 'look'})]), ('assistant', [fail]), ('user', [('text', {'text': 'again'})])]),
 'crush file': ('crush', [('user', [('text', {'text': 'look'}), ('binary', {'Path': '/w/a.png', 'MIMEType': 'image/png'})]), ('assistant', [('text', {'text': 'ok'})])]),
 'crush only a file': ('crush', [('user', [('binary', {'Path': '/w/a.png', 'MIMEType': 'image/png'})]), ('assistant', [('text', {'text': 'ok'})])]),
 'opencode command': ('opencode', [('user', {'text': 'hello'}), ('shell', SH), ('assistant', ANS('hi'))]),
 'opencode failed': ('opencode', [('user', {'text': 'hello'}), ('assistant', ERR), ('user', {'text': 'again'}), ('assistant', ANS('hi'))]),
}
PATH = {'goose': GP, 'crush': CP, 'opencode': OP}
CHATS = {'goose': ('1', '2', '3'), 'crush': ('s1', 's2', 's3'), 'opencode': ('ses_1', 'ses_2', 'ses_3')}
def write(agent, home, first, more, extra, words=''):
    """The whole database anew. `more`: new messages in the first two chats. `extra`: a third, long chat is there."""
    p = home + PATH[agent]; to = p + '.new'
    if os.path.exists(to): os.remove(to)
    c = db(to); chats = CHATS[agent][:3 if extra else 2]; W = lambda t: words + t
    second = [W('second %d' % i) for i in range(3)] + [W('MORE second %d' % i) for i in range(more)]; third = [W('long %d ' % i) + 'x' * 900 for i in range(300)] if extra else []
    if agent == 'goose':
        c.execute("CREATE TABLE sessions (id TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', session_type TEXT NOT NULL DEFAULT 'user', working_dir TEXT NOT NULL, created_at TIMESTAMP DEFAULT '2026-12-01 10:00:00', updated_at TIMESTAMP DEFAULT '2026-12-01 10:00:00')")
        c.execute("CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, message_id TEXT, session_id TEXT NOT NULL, role TEXT NOT NULL, content_json TEXT NOT NULL, created_timestamp INTEGER NOT NULL, metadata_json TEXT)")
        for s in chats: c.execute("INSERT INTO sessions (id, name, working_dir) VALUES (?,?,'/w')", (s, 'Chat ' + s))
        put = lambda s, i, m, t: gmsg(c, '%s-%d' % (s, i), s, m[0], m[1], t, *m[2:]); say = lambda t: ('user', T(t))
    elif agent == 'crush':
        c.execute("CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT NOT NULL, message_count INTEGER NOT NULL DEFAULT 0, prompt_tokens INTEGER NOT NULL DEFAULT 0, completion_tokens INTEGER NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0.0, updated_at INTEGER NOT NULL, created_at INTEGER NOT NULL)")
        c.execute("CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL, parts TEXT NOT NULL default '[]', model TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, finished_at INTEGER)")
        for s in chats: c.execute('INSERT INTO sessions VALUES (?,?,?,3,10,5,0,?,?)', (s, None, 'Chat ' + s, S // 1000, S // 1000))
        put = lambda s, i, m, t: c.execute('INSERT INTO messages (id, session_id, role, parts, created_at, updated_at, model) VALUES (?,?,?,?,?,?,?)', ('%s-%d' % (s, i), s, m[0], json.dumps([{'type': k, 'data': d} for k, d in m[1]]), S // 1000 + t, S // 1000 + t, '' if m[0] == 'user' else 'gpt-5'))
        say = lambda t: ('user', [('text', {'text': t})])
    else:
        c.execute('CREATE TABLE session_v2 (id TEXT PRIMARY KEY, directory TEXT, title TEXT, time_created INTEGER, time_updated INTEGER)')
        c.execute('CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT)')
        for s in chats: c.execute('INSERT INTO session_v2 VALUES (?,?,?,?,?)', (s, '/w', s, S, S))
        put = lambda s, i, m, t: omsg(c, '%s-%d' % (s, i), m[0], t, dict(m[1]), s); say = lambda t: ('user', {'text': t})
    for i, m in enumerate(first + [say(W('MORE first %d' % i)) for i in range(more)]): put(chats[0], i, m, i)
    for i, t in enumerate(second): put(chats[1], i, say(t), i)
    for i, t in enumerate(third): put(chats[2], i, say(t), i)
    c.commit(); c.close(); return to
def take(agent, home, how, *a, **k):
    p = home + PATH[agent]; to = write(agent, home, *a, **k)
    if how == 'replace' or not os.path.exists(p):
        if os.path.exists(p): os.rename(p, p + '.kept%d' % len(os.listdir(os.path.dirname(p))))
        os.rename(to, p)
    else:
        with open(to, 'rb') as f, open(p, 'r+b') as g: g.write(f.read()); g.truncate()
        os.remove(to)
def ids(d): return Counter((s['id'], m['native_id']) for s in d['sessions'] for m in s['messages'])
def said(d, s): return [[b for b in m['blocks'] if b.get('text') != ''] for x in d['sessions'] if x['id'] == s for m in x['messages']]
def text(d): return Counter(b['text'] for s in d['sessions'] for m in s['messages'] for b in m['blocks'] if b.get('text'))
def case(c):
    name, how, gone = c; agent, first = C[name]; t = tempfile.mkdtemp(); home = t + '/home'; os.makedirs(home); out = []; bad = False; one, two = CHATS[agent][:2]
    take(agent, home, 'replace', first, 0, True); before = lane(OLD, home, t + '/old.db', agent); size = os.path.getsize(home + PATH[agent])
    other = how == 'foreign'
    if other:  # the same ids and times, other words
        words = lambda v: [words(x) for x in v] if isinstance(v, list) else tuple(words(x) for x in v) if isinstance(v, tuple) else {k: ('foreign ' + x if k in ('text', 'command', 'message') else words(x)) for k, x in v.items()} if isinstance(v, dict) else v
        first = words(first)
    steps = [1, 2]; res = {n: [] for n, _ in V}
    for n, _ in V: shutil.copy(t + '/old.db', t + '/%s.db' % n)
    for more in steps:
        take(agent, home, 'replace' if how != 'smaller' and more == 1 else 'in place', first, more, not gone, words='foreign ' if other else '')
        fresh = lane(V[-1][1], home, t + '/fresh%d.db' % more, agent)
        for n, b in V:
            d = lane(b, home, t + '/%s.db' % n, agent); r = []
            lost = set(text(before)) - set(text(d)); twice = [k for k, v in ids(d).items() if v > 1]
            if lost: r.append('LOST %s' % sorted(lost)[:3])
            if twice: r.append('TWICE %s' % twice[:3])
            if other:
                if any('foreign' in w for w in text(d)): r.append('MIXED IN')
                if not d['notices'][-1]: r.append('not named')
            else:
                for what, s in (('changed chat', one), ('untouched chat', two)):
                    if said(d, s) != said(fresh, s): r.append('%s WAITS' % what)
                if any(d['notices']): r.append('notice: ' + d['notices'][0][0][:90])
            res[n].append('; '.join(r) or 'ok'); bad |= bool(r) and n == V[-1][0]
    assert not before['notices'][0] and sum(ids(before).values()) > 300, before['notices']
    if how == 'smaller': assert os.path.getsize(home + PATH[agent]) < size
    for n, _ in V: out.append('%-20s %-28s %-9s %s' % (name, how + (', a chat deleted' if gone else ''), n, ' | '.join(dict.fromkeys(res[n]))))
    return bad, '\n'.join(out)
cases = [(n, how, gone) for n in C for how, gone in (('replace', False), ('replace', True), ('smaller', True), ('foreign', False), ('foreign', True))]
with ThreadPoolExecutor(4) as pool: results = list(pool.map(case, cases))
for _, o in results: print(o)
print('RESULT', 'BAD' if any(b for b, _ in results) else 'ok', len(cases), 'cases'); sys.exit(any(b for b, _ in results))
