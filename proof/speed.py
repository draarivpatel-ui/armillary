"""Seconds of the first and the second import. python3 speed.py NAME=LANE..."""
import json, os, random, shutil, sqlite3, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
V = [a.split('=') for a in sys.argv[1:]]; S = 1798124400; T = tempfile.mkdtemp(); rnd = random.Random(1)
text = [' '.join(rnd.choice(['blue', 'paint', 'file', 'window', 'read', 'again', 'green']) for _ in range(35)) for _ in range(60000)]
def crush(home, other=()):
    p = home + '/.local/share/crush/crush.db'; os.makedirs(os.path.dirname(p), exist_ok=True)
    if os.path.exists(p): os.rename(p, T + '/kept-' + os.path.basename(p))  # so that the new file is sure to be another one
    db = sqlite3.connect(p)
    db.executescript("CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT NOT NULL, prompt_tokens INTEGER, completion_tokens INTEGER, updated_at INTEGER, created_at INTEGER); CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL, parts TEXT NOT NULL, model TEXT, created_at INTEGER NOT NULL); CREATE INDEX i ON messages(session_id);")
    for c in range(3000):
        db.execute('INSERT INTO sessions VALUES (?,NULL,?,10,1,?,?)', ('s%d' % c, 'Chat %d' % c, S, S))
        db.executemany('INSERT INTO messages VALUES (?,?,?,?,NULL,?)', [('m%d' % i, 's%d' % c, 'user' if i % 2 else 'assistant', json.dumps([{'type': 'text', 'data': {'text': ('other ' if c in other else '') + text[i]}}]), S + i) for i in range(c * 20, c * 20 + 20)])
    db.commit(); db.close()
def hermes(home, other=()):
    p = home + '/.hermes/state.db'; os.makedirs(os.path.dirname(p), exist_ok=True)
    if os.path.exists(p): os.rename(p, T + '/kept-' + os.path.basename(p))  # so that the new file is sure to be another one
    db = sqlite3.connect(p)
    db.executescript('CREATE TABLE sessions (id TEXT PRIMARY KEY, started_at REAL, ended_at REAL, model TEXT, title TEXT, input_tokens INTEGER, output_tokens INTEGER); CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT, timestamp REAL, active INTEGER, compacted INTEGER, message_uid TEXT); CREATE INDEX i ON messages(session_id);')
    for c in range(3000):
        db.execute('INSERT INTO sessions VALUES (?,?,NULL,?,?,10,1)', ('s%d' % c, S, 'm', 'Chat %d' % c))
        db.executemany('INSERT INTO messages VALUES (?,?,?,?,?,?,0,?)', [(i + 1, 's%d' % c, 'user' if i % 2 else 'assistant', ('other ' if c in other else '') + text[i], S + i, int(i % 20 < 14), 'u%d' % i) for i in range(c * 20, c * 20 + 20)])
    db.commit(); db.close()
def go(lane, home, arch, agent): return subprocess.run([lane, home, arch, agent, 'time'], capture_output=True, text=True, check=True).stdout.strip()[:260]
for agent, build in [('crush', crush), ('hermes-agent-cli', hermes)]:
    home = T + '/' + agent; build(home)
    for name, lane in V: print(agent, 'first, then unchanged', name, go(lane, home, f'{T}/{agent}-{name}.db', agent), flush=True)
    build(home, (7,))
    for when in ['replaced, 1 never fits, then unchanged', 'the same once more', 'the same once more']:
        for name, lane in V: print(agent, when, name, go(lane, home, f'{T}/{agent}-{name}.db', agent), flush=True)
