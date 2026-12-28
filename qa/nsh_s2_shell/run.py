#!/usr/bin/env python3
"""S2 customizable shell receipt: one isolated Gateway, the embedded TSX Panel
in the NSH shell (macOS) and the same TSX package in Chrome.

Never touches an installed service, the default port 18790 or the user's home:
the Gateway, the shell and the browser all run against a temporary root.
"""

import argparse
import base64
from contextlib import ExitStack, closing
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import socket
import sqlite3
import ssl
import subprocess
import sys
import tempfile
import time
import tomllib
import uuid

HERE = Path(__file__).resolve().parent

# Other QA drivers load this fixture by file path.
sys.path.insert(0, str(HERE))
try:
    from desktop_ipc import RateLimited as RateLimited, desktop_rpc
finally:
    sys.path.pop(0)

PANEL_APP_ID = 'com.aleph.panel'
LAYOUT_PREFIX = 'aleph.panel.layout.v1:desktop-ipc:'


def sha256(path):
    with path.open('rb') as handle:
        return hashlib.file_digest(handle, 'sha256').hexdigest()


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def seed_skill(aleph, *, primary_env=None):
    skill = aleph / 'skills' / 's5-persona-check'
    skill.mkdir(parents=True)
    key = f'primary-env: {primary_env}\n' if primary_env else ''
    (skill / 'SKILL.md').write_text(
        f'---\nname: s5-persona-check\ndescription: Isolated QA skill\n{key}---\n\nRead the synthetic persona.\n',
        encoding='utf-8')


def stage_skill_gateway(root, server, provider):
    install = root / 'install'
    revision = 'qa-v1'
    base = install / 'aleph-providers' / 'skills'
    artifact = base / revision
    artifact.mkdir(parents=True)
    server_path = Path(shutil.copy2(server, install))
    exe = '.exe' if sys.platform == 'win32' else ''
    companion = Path(shutil.copy2(provider, artifact / f'aleph-skills-provider{exe}'))
    system = {'darwin': 'macos', 'win32': 'windows'}.get(sys.platform, sys.platform)
    machine = platform.machine().lower()
    arch = {'arm64': 'aarch64', 'amd64': 'x86_64'}.get(machine, machine)
    (artifact / 'manifest.json').write_text(json.dumps({
        'revision': revision, 'platform': f'{system}-{arch}',
        'protocol': 1, 'sha256': sha256(companion),
    }), encoding='utf-8')
    (base / 'default-revision').write_text(revision + '\n', encoding='utf-8')
    return server_path


def fixture_port():
    while True:
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            port = listener.getsockname()[1]
        if port != 18790:
            return port


def write_config(aleph, port, panel_web_dir, memory_enabled=False, reverse_proxy=False, skills_enabled=False,
                 cron_enabled=False, preview_bookmarks=False, *, heartbeat_enabled=False,
                 tls_enabled=True, require_idempotency_key=False):
    web_path = '' if panel_web_dir is None else (
        f'panel_web_root = true\npanel_web_dir = {json.dumps(str(panel_web_dir))}\n'
    )
    (aleph / 'config.toml').write_text(f'''[gateway]
host = "127.0.0.1"
port = {port}
{web_path}panel_web_preview_bookmarks = {str(preview_bookmarks).lower()}
require_idempotency_key = {str(require_idempotency_key).lower()}
[gateway.tls]
enabled = {str(tls_enabled and not reverse_proxy).lower()}
[gateway.trusted_proxy]
enabled = {'true' if reverse_proxy else 'false'}
trusted_ips = ["127.0.0.1"]
[agents]
[[agents.list]]
id = "main"
default = true
name = "Main Agent"
[memory]
enabled = {'true' if memory_enabled else 'false'}
[memory.dreaming]
enabled = false
[memory.profile]
enabled = false
[memory.embedding]
providers = []
active_provider_id = ""
[cron]
enabled = {'true' if cron_enabled else 'false'}
db_path = {json.dumps(str(aleph / 'data' / 'cron-qa.db'))}
[heartbeat]
enabled = {str(heartbeat_enabled).lower()}
[mcp]
enabled = false
[acp]
enabled = false
[evolution]
enabled = false
[skills.provider]
enabled = {'true' if skills_enabled else 'false'}
''', encoding='utf-8')


def seed_nebula(aleph, dense):
    root = aleph / 'memory/note'
    categories = ('main', 'main__u-owner', 'main__u-nebula-foreign')
    frontmatter = '---\ncategory: reference\ntags: [nebulaqa]\ncreated: 2026-04-01\nupdated: 2026-04-10\n---\n\n'
    for partition in categories:
        (root / partition / 'reference').mkdir(parents=True, exist_ok=True)
    own = root / 'main__u-owner/reference'
    size = 500 if dense else 100
    for source in range(size):
        group = (source // 100) * 100
        targets = [group + (source + offset) % 100 for offset in range(1, 16 if dense else 2)]
        if dense:
            # The root already reaches every neighbor. Omitting inbound root links
            # keeps its title query from ranking dozens of body-only matches first.
            targets = list(range(1, size)) if source == 0 else [target for target in targets if target != 0]
        links = ' '.join(f'[[reference/nebula-{target:03d}]]' for target in targets)
        body = 'Personal note fixture only.\n' if source == 0 else ''
        header = frontmatter.replace('\n---\n\n', '\nsource_notes: [reference/nebula-001]\n---\n\n') if source == 0 else frontmatter
        (own / f'nebula-{source:03d}.md').write_text(header + body + links, encoding='utf-8')
    for partition, body, source in [
        ('main', 'Organization twin.', 'reference/organization-source'),
        ('main__u-nebula-foreign', 'Foreign twin.', 'reference/foreign-source'),
    ]:
        header = frontmatter.replace('\n---\n\n', f'\nsource_notes: [{source}]\n---\n\n')
        (root / partition / 'reference/nebula-000.md').write_text(header + body, encoding='utf-8')
    oversized = frontmatter + ('星云 "\\" ' * 160_000)
    (own / 'nebula-oversize.md').write_text(oversized, encoding='utf-8')


def seed_session_history(aleph, *, index, with_preview=False):
    rows = [(f'agent:main:main:s{100 + number}', number) for number in range(22)]
    if index:
        with closing(sqlite3.connect(aleph / 'metadata.db')) as db, db:
            db.executemany('''INSERT INTO sessions
                (session_id, agent_id, started_at, transcript_path, tool_outputs_path,
                 message_count, tool_call_count, compression_status, created_at, updated_at)
                VALUES (?, 'main', ?, 'private/transcript.md', 'private/tools.jsonl', 2, 1, ?, ?, ?)''', [
                    (key, 1700000000 + number, 'archived' if number in (0, 21) else 'pending',
                     1700000000 + number, 1700000000 + number)
                    for key, number in rows
                ])
            if with_preview:
                db.executemany('INSERT INTO session_transcripts_fts (session_id, content) VALUES (?, ?)', [
                    (rows[0][0], 'Synthetic archived transcript for the paired user.'),
                    (rows[-1][0], 'Synthetic archived transcript with a foreign-only marker.'),
                ])
        if with_preview:
            key, _number = rows[0]
            folder = aleph / 'raw' / 'sessions' / hashlib.sha256(key.encode()).hexdigest()
            folder.mkdir(parents=True, exist_ok=True)
            (folder / 'transcript.md').write_text('Synthetic archived transcript for the paired user.\n', encoding='utf-8')
            (folder / 'tool_outputs.md').write_text('Synthetic archived tool output.\n', encoding='utf-8')
            (folder / 'metadata.json').write_text(json.dumps({
                'session_id': key, 'agent_id': 'main', 'started_at': 1700000000,
                'transcript_path': 'private/transcript.md', 'tool_outputs_path': 'private/tools.jsonl',
                'message_count': 2, 'tool_call_count': 1, 'compression_status': 'archived', 'tags': [],
            }), encoding='utf-8')
        return
    for key, number in rows:
        session = aleph / 'data' / 'sessions' / (key.replace(':', '_') if os.name == 'nt' else key)
        session.mkdir(parents=True)
        (session / 'metadata.json').write_text(json.dumps({
            'key': key, 'agent_id': 'main', 'session_type': 'main',
            'created_at': 1700000000 + number, 'last_active_at': 1700000000 + number,
            'message_count': 2, 'total_tokens': 10,
            'owner_user_id': 'u-s5-foreign' if number == 21 else 'u-owner',
        }), encoding='utf-8')


def seed_panel_filter_sessions(aleph, count):
    """Write the same two-agent session metadata for each isolated replay."""
    if count not in (100, 1000):
        raise ValueError('expected a 100- or 1000-session Panel fixture')
    sessions = aleph / 'data' / 'sessions'
    sessions.mkdir(parents=True, exist_ok=True)
    if any(sessions.iterdir()):
        raise ValueError('Panel fixture requires an empty session store')

    topics = ('Panel shared title', 'Panel shared title', None,
              'Calibration English', '校准中文')
    digest = hashlib.sha256()
    for index in range(count):
        agent = ('main', 'panel-benchmark')[index % 2]
        number = index // 2
        key = f'agent:{agent}:main:panel-fixture-{number:04d}'
        timestamp = 1700000000 + index
        row = {
            'key': key, 'agent_id': agent, 'session_type': 'main',
            'created_at': timestamp, 'last_active_at': timestamp,
            'message_count': 0, 'total_tokens': 0, 'owner_user_id': 'u-owner',
        }
        topic = topics[number] if number < len(topics) else f'Panel fixture {agent} {number:04d}'
        if topic is not None:
            row['topic'] = topic
        data = (json.dumps(row, ensure_ascii=False, sort_keys=True) + '\n').encode('utf-8')
        folder = sessions / (key.replace(':', '_') if os.name == 'nt' else key)
        folder.mkdir()
        (folder / 'metadata.json').write_bytes(data)
        digest.update(data)
    return digest.hexdigest()


def seed_raw_memory(aleph):
    rows = [('main__u-owner', f'Owner raw record {index:02d}', index) for index in range(21)]
    rows += [('main', 'Organization raw fixture', 21), ('main__u-s5-foreign', 'Foreign raw fixture', 22)]
    with closing(sqlite3.connect(aleph / 'metadata.db')) as db, db:
        for partition, body, index in rows:
            record_id = f's5-raw-{index:02d}'
            file_id = f'81465d04-df46-46dc-9cd2-{index:012d}'
            created_at = 1_700_000_000 + index
            digest = hashlib.sha256(partition.encode()).hexdigest()
            folder = aleph / 'raw' / 'memories' / digest
            folder.mkdir(parents=True, exist_ok=True)
            (folder / f'{file_id.replace("-", "")}.md').write_text(
                f'---\nid: {record_id}\nagent_id: {partition}\nsource: transcript\ncreated_at: {created_at}\n---\n{body}',
                encoding='utf-8')
            db.execute('''INSERT INTO raw_memory_index
                (id, file_id, agent_id, source, is_processed, created_at) VALUES (?, ?, ?, 'transcript', 1, ?)''',
                       (record_id, file_id, partition, created_at))


def verify_raw_delete_ipc(endpoint):
    with desktop_rpc(endpoint, name='memory-raw-qa') as call:
        snapshot = call('panel.capabilities.snapshot', {})
        if not any('memory.delete' in row['descriptor']['permissions']
                   for row in snapshot['declarations'] if row['descriptor']['key']['tab_id'] == 'memory-nebula'):
            return {'advertised': False}

        def delete(record_id, key):
            return call('memory.delete', {'id': record_id, 'idempotency_key': key})

        def denial(record_id):
            try:
                delete(record_id, str(uuid.uuid4()))
            except RuntimeError as error:
                require('No raw memory found' in str(error), f'unexpected denial: {error}')
                return
            raise AssertionError(f'Deleted inaccessible record {record_id}')

        denial('s5-raw-22')
        denial('s5-raw-99')
        key = str(uuid.uuid4())
        require(delete('s5-raw-01', key) == {'ok': True}, 'Owner raw IPC delete failed')
        require(delete('s5-raw-01', key) == {'ok': True}, 'Owner raw IPC replay changed the result')
        rows = call('memory.search', {'agent_id': 'main', 'query': 'Owner raw record 01', 'limit': 20, 'offset': 0})
        require(rows['total'] == 0, 'Owner raw IPC deletion was not visible on readback')
        return {'advertised': True, 'owner_deleted': True, 'replay_confirmed': True,
                'hidden_denied': True, 'missing_denied': True, 'readback': rows['total']}


def seed_write_decisions(aleph):
    rows = [
        ('s5-decision-accepted', 'main__u-owner', 'add', 'written', 'S5 accepted preference', 1700000100),
        ('s5-decision-rejected', 'main__u-owner', 'add', 'over_budget', 'S5 refused preference', 1700000101),
        ('s5-decision-foreign', 'main__u-s5-foreign', 'add', 'written', 'S5 foreign preference', 1700000102),
    ]
    with closing(sqlite3.connect(aleph / 'metadata.db')) as db, db:
        db.executemany('''INSERT INTO memory_write_decisions
            (id, agent_id, action, reason, subject, created_at) VALUES (?, ?, ?, ?, ?, ?)''', rows)


def seed_curated_memory(aleph):
    for partition, body in (
        ('main__u-owner', '偏好记录\n§\n'),
        ('main__u-s5-foreign', 'S5 foreign curated entry\n§\n'),
    ):
        agent = aleph / 'agents' / partition
        agent.mkdir(parents=True, exist_ok=True)
        (agent / 'MEMORY.md').write_text(body, encoding='utf-8', newline='\n')


def seed_project_directory(aleph, with_workspace):
    workspace = None
    if with_workspace:
        workspace = (aleph.parent / 'project-fixture').resolve()
        (workspace / 'docs').mkdir(parents=True)
        (workspace / 'empty').mkdir()
        (workspace / 'docs' / 'sample.txt').write_text('S5 scoped workspace preview\n', encoding='utf-8')
        (workspace / '.env').write_text('FIXTURE_ONLY=excluded\n', encoding='utf-8')
        with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('\n[sandbox]\ndeny_read_globs = ["**/.env"]\n')
    with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
        for project_id, name, owner in (
            ('p-s5-visible', 'S5 shared project room', 'u-owner'),
            ('p-s5-private', 'S5 foreign project room', 'u-s5-foreign'),
        ):
            db.execute('''INSERT INTO projects
                (id, name, owner_user_id, created_at, updated_at, last_used_at)
                VALUES (?, ?, ?, 1700000000, 1700000000, 1700000000)''', (project_id, name, owner))
            db.execute('INSERT INTO project_members (project_id, user_id, added_at) VALUES (?, ?, 1700000000)',
                       (project_id, owner))
        if workspace:
            db.execute('UPDATE projects SET workspace_path = ? WHERE id = ?', (str(workspace), 'p-s5-visible'))


def seed_project_notes(aleph):
    frontmatter = '---\ncategory: reference\ntags: [projectqa]\ncreated: 2026-04-01\nupdated: 2026-04-10\n---\n\n'
    for partition, filename in [('main__p-s5-visible', 's5-room-note'),
                                ('main__p-s5-private', 's5-foreign-note'),
                                ('main', 's5-organization-note')]:
        folder = aleph / 'memory' / 'note' / partition / 'reference'
        folder.mkdir(parents=True, exist_ok=True)
        (folder / f'{filename}.md').write_text(frontmatter + 'Synthetic note for project scope.\n', encoding='utf-8')


def seed_project_board(aleph):
    data = aleph / 'data'
    with sqlite3.connect(data / 'projects.db') as db:
        db.execute('''INSERT INTO projects
            (id, name, owner_user_id, created_at, updated_at, last_used_at)
            VALUES ('p-s5-board-empty', 'S5 empty project room', 'u-owner', 1700000000, 1700000000, 1700000000)''')
        db.execute('''INSERT INTO project_members (project_id, user_id, added_at)
            VALUES ('p-s5-board-empty', 'u-owner', 1700000000)''')
    with sqlite3.connect(data / 'teams.db') as db:
        db.executemany('''INSERT INTO teams
            (id, name, leader_id, created_at, owner_user_id, scope_id) VALUES (?, ?, 'main', 1, ?, ?)''', [
            ('s5-room-team', 'S5 Room team', 'u-owner', 'project:p-s5-visible'),
            ('s5-foreign-team', 'S5 Foreign room team', 'u-s5-foreign', 'project:p-s5-private'),
            ('s5-personal-team', 'S5 Personal team', 'u-owner', None),
        ])
    with sqlite3.connect(data / 'coord.db') as db:
        db.executemany('''INSERT INTO coord_tasks
            (id, team_id, subject, created_at) VALUES (?, ?, ?, 1)''', [
            ('s5-room-task', 's5-room-team', 'S5 Room release notes'),
            ('s5-foreign-task', 's5-foreign-team', 'S5 Foreign release notes'),
        ])


def seed_agent_teams(aleph):
    with sqlite3.connect(aleph / 'data' / 'teams.db') as teams:
        teams.executemany('''INSERT INTO teams
            (id, name, leader_id, created_at, owner_user_id) VALUES (?, ?, 'main', 1, ?)''', [
            ('s5-agent-team', 'S5 Agent team', 'u-owner'),
            ('s5-private-team', 'S5 Private Agent team', 'u-s5-other'),
        ])
        teams.executemany('''INSERT INTO team_members
            (team_id, agent_id, role, joined_at) VALUES (?, 'main', 'leader', 1)''', [
            ('s5-agent-team',), ('s5-private-team',),
        ])


def seed_scheduled_job(database, count=1):
    database.parent.mkdir(exist_ok=True)
    job = {
        'id': 's5-disabled-job', 'name': 'S5 release reminder', 'agent_id': 'main',
        'prompt': 'Synthetic reminder used for read-only QA', 'enabled': False,
        'schedule_kind': {'kind': 'at', 'at': 1893456000000}, 'session_target': 'isolated',
        'state': {'last_delivery_status': 'delivered'},
        'failure_alert': {'after': 3, 'cooldown_ms': 90000, 'target': {'kind': 'Memory'}},
    }
    # Seed the disabled job before CronService loads its in-memory job index.
    with closing(sqlite3.connect(database)) as db, db:
        db.execute('''CREATE TABLE cron_jobs (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, agent_id TEXT NOT NULL DEFAULT 'main',
            enabled INTEGER NOT NULL DEFAULT 1, data TEXT NOT NULL)''')
        for index in range(count):
            entry = job if index == 0 else {**job, 'id': f"{job['id']}-{index}", 'name': f"{job['name']} {index}"}
            db.execute('INSERT INTO cron_jobs VALUES (?, ?, ?, 0, ?)',
                       (entry['id'], entry['name'], entry['agent_id'], json.dumps(entry)))
    return job['id']


def seed_scheduled_run(database, job_id, count=1):
    started_at = time.time_ns() // 1_000_000 - 1000
    with closing(sqlite3.connect(database)) as db, db:
        db.executemany('''INSERT INTO cron_job_runs
            (id, job_id, trigger_source, status, started_at, ended_at, duration_ms, created_at, delivery_status)
            VALUES (?, ?, 'manual', 'ok', ?, ?, 23, ?, 'Delivered')''', [
                (f'{job_id}-run-{index}' if count > 1 else 's5-fixture-run', job_id,
                 started_at - index * 1000, started_at - index * 1000 + 23, started_at - index * 1000)
                for index in range(count)
            ])


def seed_observation(aleph, task_activity=False, *, review=False):
    data = aleph / 'data'
    with sqlite3.connect(data / 'teams.db') as teams:
        teams.executemany('''INSERT INTO teams
            (id, name, leader_id, created_at, owner_user_id) VALUES (?, ?, 'main', 1, ?)''', [
            ('s4-owned', 'S4 Release', 'u-owner'),
            ('s4-foreign', 'S4 Private', 'u-s4-other'),
        ])
        teams.execute("UPDATE teams SET description = 'Coordinate the release fixture' WHERE id = 's4-owned'")
        teams.execute("INSERT INTO team_members (team_id, agent_id, role, joined_at) VALUES ('s4-owned', 's5-reviewer', 'reviewer', 1)")
        if task_activity:
            teams.executemany('''INSERT INTO team_events
                (id, team_id, event_type, agent_id, payload, timestamp)
                VALUES (?, ?, 'task_completed', 's5-reviewer', ?, '2026-11-28T00:00:00Z')''', [
                ('s5-visible-task-event', 's4-owned', json.dumps({'task_id': 's4-visible-task'})),
                ('s5-other-task-event', 's4-owned', json.dumps({'task_id': 's4-other-task'})),
                ('s5-foreign-task-event', 's4-foreign', json.dumps({'task_id': 's4-visible-task'})),
            ])
    coord = data / 'coord.db'
    with sqlite3.connect(coord) as tasks:
        tasks.executemany('''INSERT INTO coord_tasks
            (id, team_id, subject, created_at) VALUES (?, ?, ?, 1)''', [
            ('s4-visible-task', 's4-owned', 'S4 publish notes'),
            ('s4-other-task', 's4-foreign', 'S4 private task'),
        ])
        if task_activity:
            tasks.execute('''UPDATE coord_tasks SET description = ?, owner = ?, priority = 'high', result = ?
                WHERE id = 's4-visible-task' ''', ('Publish the reviewed release checklist', 's5-reviewer', 'Release checklist approved'))
            tasks.execute("UPDATE coord_tasks SET description = 'Private task description' WHERE id = 's4-other-task'")
            tasks.execute('''INSERT INTO coord_task_runs
                (id, task_id, agent_id, started_at, ended_at, status, summary)
                VALUES ('s5-run', 's4-visible-task', 's5-reviewer', 1, 2, 'completed', 'Checked the release fixture')''')
            tasks.execute('''INSERT INTO coord_task_comments
                (id, task_id, author, body, created_at)
                VALUES ('s5-comment', 's4-visible-task', 's5-reviewer', 'Ready for the release review', 2)''')
            tasks.executemany('''INSERT INTO coord_task_journals
                (task_id, agent_id, summary, decisions, artifacts_ref, next_steps, confidence, created_at)
                VALUES (?, 's5-reviewer', ?, '["Keep the checklist"]', '["release.md"]', '["Publish the notes"]', 80, 2)''', [
                ('s4-visible-task', 'Recorded the release decision'),
                ('s4-other-task', 'Private exit journal'),
            ])
        if review:
            tasks.execute('''INSERT INTO coord_tasks (id, team_id, subject, status, metadata, created_at)
                VALUES ('s5-review-task', 's4-owned', 'S5 review measurement', 'waiting_review', ?, 1)''',
                (json.dumps({'require_grounding': True}),))
            tasks.execute('''INSERT INTO coord_task_runs
                (id, task_id, agent_id, started_at, ended_at, status)
                VALUES ('s5-review-run', 's5-review-task', 's5-reviewer', 1, 2, 'completed')''')
    return str(coord)


def stop(child, timeout=15):
    if child.poll() is None:
        child.send_signal(signal.SIGTERM)
        try:
            return child.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=5)
            return 'killed'
    return child.returncode


class Gateway:
    def __init__(self, server, root, env, port, log, bind='127.0.0.1'):
        self.server, self.root, self.env, self.port, self.log = server, root, env, port, log
        self.bind = bind
        self.child = None
        self.endpoint = None

    def start(self, name=None, *, discover_desktop=False, graceful_shutdown=False, certificate=None):
        self.endpoint = Path(os.getenv("ALEPH_QA_IPC_DIR", self.root)) / name if name else None
        argv = [str(self.server), '--bind', self.bind, '--port', str(self.port), '--bundled-content-only']
        if discover_desktop or graceful_shutdown:
            argv.append('--desktop-shutdown-stdin')
        if discover_desktop:
            if self.endpoint is not None:
                raise ValueError('choose a fixed Desktop IPC socket or packaged discovery')
            argv.append('--desktop-ipc-auto')
        elif self.endpoint is not None:
            argv += ['--desktop-ipc', str(self.endpoint)]
        argv.append('start')
        self.child = subprocess.Popen(
            argv, cwd=self.root, env=self.env, stdout=self.log, stderr=subprocess.STDOUT,
            stdin=subprocess.PIPE if discover_desktop or graceful_shutdown else None, start_new_session=True,
        )
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline and self.child.poll() is None:
            if self.https_ready(certificate):
                if discover_desktop and self.endpoint is None:
                    status = subprocess.run([str(self.server), 'status', '--json'],
                                            env=self.env, capture_output=True, timeout=5)
                    if status.returncode == 0:
                        endpoint = json.loads(status.stdout).get('desktop_ipc')
                        if endpoint:
                            self.endpoint = Path(endpoint['path'])
                if (not discover_desktop and self.endpoint is None) or (
                        self.endpoint is not None and self.endpoint.exists()):
                    return
            time.sleep(0.2)
        raise RuntimeError('isolated Gateway did not mount required listeners')

    def https_ready(self, certificate=None):
        try:
            if certificate is not None:
                ssl.create_default_context(cafile=str(certificate))
            connect_host = '127.0.0.1' if self.bind == '0.0.0.0' else self.bind
            with socket.create_connection((connect_host, self.port), timeout=0.5):
                return True
        except OSError:
            return False

    def stop(self):
        if self.child.stdin is not None and self.child.poll() is None:
            try:
                self.child.stdin.write(b'\n')
                self.child.stdin.close()
                return self.child.wait(timeout=90)
            except (BrokenPipeError, subprocess.TimeoutExpired):
                pass
        return stop(self.child)


class Desktop:
    """Launches the shell binary and inspects its windows and storage."""

    def __init__(self, shell, winlist, root, env, out):
        self.shell, self.winlist, self.root, self.env, self.out = shell, winlist, root, env, out
        self.storage_dir = Path(env['HOME']) / 'Library/Application Support' / PANEL_APP_ID

    @property
    def storage(self):
        layouts = self.storage_dir / 'tab-layouts.json'
        return layouts if layouts.is_file() else self.storage_dir / 'storage.json'

    def main_window(self, pid):
        result = subprocess.run([str(self.winlist), str(pid)], capture_output=True, text=True, timeout=10)
        windows = [json.loads(line) for line in result.stdout.splitlines() if line.strip()]
        candidates = [w for w in windows if w['layer'] == 0 and w['name'] == 'Aleph']
        return max(candidates, key=lambda w: (w['onscreen'], w['width'] * w['height']), default=None)

    def bring_to_front(self, pid):
        # A freshly launched shell may still be staged when activation returns.
        subprocess.run(
            ['osascript', '-e', 'tell application "System Events"', '-e',
             f'tell first process whose unix id is {pid}', '-e', 'set visible to true',
             '-e', 'set frontmost to true', '-e', 'try', '-e',
             'perform action "AXRaise" of first window', '-e', 'end try',
             '-e', 'end tell', '-e', 'end tell'],
            check=True, capture_output=True, timeout=20,
        )

    def visible_window(self, child):
        deadline = time.monotonic() + 12
        window = self.main_window(child.pid)
        while time.monotonic() < deadline and child.poll() is None:
            if window and window['onscreen'] and window['width'] >= 400:
                return window
            self.bring_to_front(child.pid)
            time.sleep(0.4)
            window = self.main_window(child.pid)
        return window

    def threads(self, pid):
        result = subprocess.run(['ps', '-M', '-p', str(pid)], capture_output=True, text=True, timeout=10)
        return max(len(result.stdout.splitlines()) - 1, 0)

    def rss_kib(self, pid):
        result = subprocess.run(['ps', '-o', 'rss=', '-p', str(pid)],
                                capture_output=True, text=True, timeout=5)
        return int(result.stdout.strip()) if result.stdout.strip().isdigit() else 0

    def run(self, name, extra_env, settle, action=None, *, args=(), capture_screen=True):
        """One launch: wait for the main window, bring it to the front, let it
        settle, run `action(pid)` if given (S3 types into it), capture it."""
        log = (self.out / f'desktop-{name}.log').open('w', encoding='utf-8')
        child = subprocess.Popen(
            [str(self.shell), *args], cwd=self.root, env={**self.env, **extra_env},
            stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
        )
        try:
            deadline = time.monotonic() + 60
            window = None
            while time.monotonic() < deadline and child.poll() is None and window is None:
                window = self.main_window(child.pid)
                time.sleep(0.3)
            require(window is not None, f'{name}: the shell opened no main window')
            self.bring_to_front(child.pid)
            peak_rss_kib = self.rss_kib(child.pid)
            deadline = time.monotonic() + settle
            while time.monotonic() < deadline and child.poll() is None:
                peak_rss_kib = max(peak_rss_kib, self.rss_kib(child.pid))
                time.sleep(0.25)
            # A VM or another test runner can take focus during the settle window.
            self.bring_to_front(child.pid)
            time.sleep(0.2)
            window = self.visible_window(child)
            require(window and window['onscreen'] and window['width'] >= 400,
                    f'{name}: the main window is not in front: {window}')
            if action is not None:
                action(child.pid)
                peak_rss_kib = max(peak_rss_kib, self.rss_kib(child.pid))
                window = self.visible_window(child)
                require(window and window['onscreen'] and window['width'] >= 400,
                        f'{name}: the main window is not in front after interaction: {window}')
            require(child.poll() is None, f'{name}: the shell exited early')
            image = None
            if capture_screen:
                image = self.out / f'desktop-{name}.png'
                for attempt in range(3):
                    capture = subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}', str(image)],
                                             capture_output=True, text=True, timeout=20)
                    if capture.returncode == 0:
                        break
                    if attempt == 2:
                        raise RuntimeError(f'{name}: window capture failed: {capture.stderr.strip()}')
                    window = self.visible_window(child)
                    require(window and window['onscreen'], f'{name}: window disappeared during capture')
            return {
                'phase': name,
                'window': {k: window[k] for k in ('width', 'height', 'name')},
                'threads': self.threads(child.pid),
                'sampled_peak_rss_kib': peak_rss_kib or None,
                'screenshot': image.name if image else None,
            }
        finally:
            result = stop(child)
            log.close()
            print(f'desktop {name}: shell exit {result}', flush=True)

    def layout(self):
        entries = json.loads(self.storage.read_text(encoding='utf-8'))
        keys = [key for key in entries if key.startswith(LAYOUT_PREFIX)]
        require(len(keys) == 1, f'expected one desktop layout entry, found {keys}')
        return keys[0], json.loads(entries[keys[0]])

    def write_layout(self, key, layout):
        """Replace the stored layout while the shell is not running."""
        entries = json.loads(self.storage.read_text(encoding='utf-8'))
        entries[key] = json.dumps(layout, separators=(',', ':'))
        self.storage.write_text(json.dumps(entries), encoding='utf-8')


def tabs(*tab_ids):
    return [{'plugin_id': 'aleph', 'tab_id': tab_id} for tab_id in tab_ids]


def pairing_ticket(server, root, env, user='u-owner'):
    result = subprocess.run(
        [str(server), 'pair', '--user', user], cwd=root, env=env,
        capture_output=True, text=True, timeout=60,
    )
    match = re.search(r'aleph-bt-[0-9a-f-]{36}', result.stdout)
    require(result.returncode == 0 and match, 'could not mint a pairing ticket')
    return match.group(0)


def start_reverse_proxy(root, upstream, log):
    cert, key, binary = root / 'proxy-cert.pem', root / 'proxy-key.pem', root / 'reverse-proxy'
    subprocess.run(
        ['openssl', 'req', '-new', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1',
         '-nodes', '-days', '1', '-subj', '/CN=127.0.0.1', '-addext', 'subjectAltName=IP:127.0.0.1',
         '-out', str(cert), '-keyout', str(key)],
        check=True, stdout=log, stderr=log, timeout=15,
    )
    subprocess.run(['go', 'build', '-o', str(binary), str(HERE / 'reverse_proxy.go')],
                   check=True, stdout=log, stderr=log, timeout=90)
    port = fixture_port()
    child = subprocess.Popen([binary, '-port', str(port), '-upstream', str(upstream),
                              '-cert', cert, '-key', key], stdout=log, stderr=log)
    try:
        deadline = time.monotonic() + 10
        while child.poll() is None and time.monotonic() < deadline:
            try:
                with socket.create_connection(('127.0.0.1', port), timeout=0.5):
                    return child, port, cert
            except OSError:
                time.sleep(0.1)
        raise RuntimeError('TLS proxy failed to start; see proxy.log')
    except BaseException:
        stop(child)
        raise


def receipt(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    report = {
        'platform': sys.platform,
        'server_sha256': sha256(args.server),
        'skills_provider_sha256': sha256(args.skills_provider) if args.skills_provider else None,
        'shell_sha256': sha256(args.shell) if args.shell else None,
        'nebula_fixture': args.nebula,
        'web_transport': 'tls_terminating_proxy' if args.reverse_proxy else 'native_tls',
        'web_index_sha256': sha256(args.web / 'index.html'),
        'web_assets': 'embedded' if args.embedded_web else 'directory',
    }
    if args.approval_only:
        # Identify the harness separately from the prebuilt gateway and web assets.
        directory = Path(__file__).resolve().parent
        try:
            revision = subprocess.check_output(
                ['git', 'rev-parse', '--verify', 'HEAD'], cwd=directory,
                stderr=subprocess.DEVNULL, text=True, timeout=5,
            ).strip()
        except (OSError, subprocess.SubprocessError):
            revision = None
        report['qa_revision'] = revision
        report['qa_sha256'] = {name: sha256(directory / name) for name in ('run.py', 'web-panel.cjs')}
    if args.web_source_sha or args.approval_only:
        manifest = out / 'web-assets.json'
        manifest.write_text(json.dumps({
            'source_sha': args.web_source_sha,
            'build_source_dirty': args.web_source_dirty,
            'files': {path.relative_to(args.web).as_posix(): sha256(path)
                      for path in sorted(args.web.rglob('*')) if path.is_file()},
        }, indent=2) + '\n', encoding='utf-8')
        report['web_asset_manifest_sha256'] = sha256(manifest)
    preview_behavior = args.preview_bookmarks and args.gateway_behavior
    preview_settings = args.preview_bookmarks and any((
        args.provider_settings, args.embedding_settings, args.execution_settings,
        args.session_history, args.skill_settings, args.memory_settings,
    ))
    preview_usage = args.preview_bookmarks and args.usage
    preview_memory = args.preview_bookmarks and not (
        args.gateway_logs or args.legacy_credentials or preview_behavior or preview_settings
        or preview_usage or args.dashboard or args.scheduled_jobs
    )
    with ExitStack() as resources:
        directory = resources.enter_context(tempfile.TemporaryDirectory(
            prefix='aleph-s2-', dir='/tmp' if sys.platform == 'darwin' and (not args.web_only or args.memory_raw) else None))
        root = Path(directory)
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        port = fixture_port()
        web_override = None if args.embedded_web else args.web
        if args.overview_baseline:
            web_override = root / 'panel-benchmark'
            shutil.copytree(args.overview_baseline, web_override)
            shutil.copytree(args.web, web_override, dirs_exist_ok=True)
        write_config(aleph, port, web_override,
                     memory_enabled=args.nebula != 'off' and (
                         (args.preview_bookmarks and not args.memory_settings) or args.dashboard or args.project_memory
                         or args.memory_raw or args.session_history or args.nebula in ('normal', 'dense')
                     ),
                     reverse_proxy=args.reverse_proxy, skills_enabled=args.agent_catalog or args.skill_settings,
                     cron_enabled=args.scheduled_jobs or args.dashboard,
                     heartbeat_enabled=args.scheduled_heartbeat,
                     preview_bookmarks=args.preview_bookmarks or args.dashboard,
                     require_idempotency_key=args.teams_workspace)
        if args.dashboard or args.scheduled_heartbeat or args.project_chat:
            # These scenarios open several fresh WebSockets within one auth window.
            max_auth_requests = 60 if args.project_chat else 40
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write(f'\n[gateway.rate_limit.auth]\nmax_requests = {max_auth_requests}\n')
        if args.dashboard or args.scheduled_heartbeat or (
            args.execution_settings and os.environ.get('ALEPH_QA_EXECUTION_READ_SAMPLES') == '1'
        ):
            # Combined scenarios share the same origin and complete many reads in one window.
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 1000\n')
        if args.nebula == 'normal' or preview_memory:
            seed_curated_memory(aleph)
        if args.project_memory:
            seed_project_notes(aleph)
        if args.conversation_files and not args.chat_attachments:
            raise RuntimeError('Conversation files verification requires --chat-attachments')
        fixture_chat = (args.project_chat or args.project_board or args.chat_model or args.chat_reasoning
                        or args.chat_approval or args.chat_attachments or args.settled_thoughts or args.chat_cache
                        or args.conversation_exports or args.chat_halt)
        halt_prompt = 'Exercise the fixture iteration cap'
        if args.chat_halt:
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write('\n[execution]\nmax_iterations = 3\n')
            subprocess.run([sys.executable, str(HERE.parent / 'plan_handoff' / 'add_overrides.py'),
                            str(aleph / 'config.toml'), 'bash=allow'], check=True)

        def halt_turn(messages, tools):
            if tools and any(halt_prompt in str(message.get('content', ''))
                             for message in messages if message.get('role') == 'user'):
                return (f'qa_halt_{len(messages)}', 'bash', {'cmd': 'true'})
            return None
        fixture_execution = fixture_chat or preview_usage or args.scheduled_heartbeat
        if args.provider_settings and (fixture_chat or args.scheduled_heartbeat):
            raise RuntimeError('Provider settings and Heartbeat or Chat require separate provider fixtures')
        if fixture_execution:
            sys.path.insert(0, str(HERE.parent / 'nsh_s3_chat'))
            import fixture_provider
            provider = fixture_provider.install(aleph, root / 'desktop-ready', root / 'desktop-release',
                                                root / 'web-release', out / 'provider.log',
                                                alternate_model='qa-s5-alternate' if args.chat_model else None,
                                                settled_thoughts=args.settled_thoughts,
                                                tool_turn=halt_turn if args.chat_halt else None,
                                                cache_read_tokens=300 if args.chat_cache else 0)
            resources.callback(provider.server_close)
            resources.callback(provider.shutdown)
        if args.chat_model:
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write('\n[[providers.qa-s3.model_defs]]\nid = "qa-s5-alternate"\ncontext_window = 512000\n')
        if args.settled_thoughts:
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write('\n[thought_translation]\nai_model = "qa-s3/qa-s3-model"\n')
        if args.chat_approval:
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write('\n[policies]\nexec_tier = "ask"\n')
        cron_db = aleph / 'data' / 'cron-qa.db'
        scheduled_job = seed_scheduled_job(cron_db, count=8 if args.overview_baseline else 1) if args.scheduled_jobs else None
        if args.agent_settings or args.provider_settings:
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write('''
[providers.anthropic]
protocol = "anthropic"
base_url = "http://127.0.0.1:9"
api_key = "s5-fixture-key"
models = ["s5-settings-model"]
enabled = true
verified = true
''')
        if args.provider_settings:
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write('''
[general]
default_provider = "anthropic"
[providers.s5-secondary]
protocol = "anthropic"
base_url = "http://127.0.0.1:9"
api_key = "s5-secondary-fixture-key"
models = ["s5-secondary-model"]
enabled = true
verified = true
''')
        if args.embedding_settings:
            config_path = aleph / 'config.toml'
            config_text = config_path.read_text(encoding='utf-8')
            config_path.write_text(config_text.replace('providers = []\nactive_provider_id = ""', '''active_provider_id = "s5-embed-primary"
[[memory.embedding.providers]]
id = "s5-embed-primary"
name = "Primary fixture embedder"
preset = "custom"
api_base = "http://127.0.0.1:9/v1"
api_key = "s5-embedding-synthetic"
models = ["s5-primary-embedding"]
dimensions = 4
verified = true
[[memory.embedding.providers]]
id = "s5-embed-secondary"
name = "Secondary fixture embedder"
preset = "custom"
api_base = "http://127.0.0.1:9/v1"
models = ["s5-secondary-embedding"]
dimensions = 8
verified = true'''), encoding='utf-8')
        if args.agent_catalog or args.skill_settings:
            seed_skill(aleph)
        if args.agent_files:
            agent_files = aleph / 'agents' / 'main'
            agent_files.mkdir(parents=True)
            (agent_files / 'S5-QA.md').write_text('Synthetic S5 persona contents\n', encoding='utf-8')
        if args.nebula in ('normal', 'dense') or preview_memory:
            seed_nebula(aleph, args.nebula == 'dense')
        if args.memory_raw:
            for partition, filename in [('main', 's5-raw-citation'), ('main__u-s5-foreign', 's5-foreign-citation')]:
                folder = aleph / 'memory' / 'note' / partition / 'reference'
                folder.mkdir(parents=True, exist_ok=True)
                (folder / f'{filename}.md').write_text(
                    '---\ncategory: reference\ncreated: 2026-04-01\nupdated: 2026-04-10\n'
                    'source_notes: [s5-raw-21]\n---\n\nSynthetic note that cites the organization record.\n', encoding='utf-8')
        if args.session_history:
            seed_session_history(aleph, index=False)
        env = {
            'PATH': os.environ['PATH'],
            'HOME': str(home),
            'ALEPH_HOME': str(aleph),
            'RUST_LOG': 'info',
            'NO_PROXY': '127.0.0.1,localhost',
        }
        if os.name == 'nt':
            for name in ('SystemRoot', 'WINDIR', 'TEMP', 'TMP', 'COMSPEC'):
                if name in os.environ:
                    env[name] = os.environ[name]
            for name in ('USERPROFILE', 'LOCALAPPDATA', 'APPDATA'):
                env[name] = str(home)
        shell_env = {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}
        desktop = None if args.web_only else Desktop(args.shell, args.winlist, root, shell_env, out)
        server = stage_skill_gateway(root, args.server, args.skills_provider) if args.skills_provider else args.server
        with (out / 'gateway.log').open('w', encoding='utf-8') as log:
            gateway = Gateway(server, root, env, port, log)
            phases = []
            proxy = None
            certificate = aleph / 'data/tls/cert.pem'
            try:
                if desktop is None:
                    gateway.start('memory.sock' if args.memory_raw and sys.platform == 'darwin' else None,
                                  graceful_shutdown=os.name == 'nt',
                                  certificate=None if args.reverse_proxy else certificate)
                    report['desktop'] = 'not run (web-only)'
                else:
                    key = desktop_phases(desktop, gateway, phases, report, args.nebula, args.native_view,
                                         memory_menu=args.desktop_memory_menu)
                    if args.desktop_memory_menu:
                        (out / 'desktop-report.json').write_text(f'{json.dumps(report["desktop"], indent=2)}\n', encoding='utf-8')
                        require(gateway.stop() == 0, 'Gateway did not stop cleanly after the desktop Memory probe')
                        gateway.start('memory-web.sock' if args.memory_raw else None)

                if args.memory_raw:
                    seed_raw_memory(aleph)
                if args.nebula == 'normal':
                    seed_write_decisions(aleph)
                if args.session_history:
                    seed_session_history(aleph, index=True, with_preview=args.session_preview)

                with_projects = (args.projects or args.project_workspace or args.project_rename or args.project_archive
                                 or args.project_members or args.project_workspace_bind or args.project_channels
                                 or args.project_channel_write or args.project_memory or args.project_board
                                 or args.project_create or args.project_chat)
                project_folder = None
                if with_projects:
                    require(gateway.stop() == 0, 'Gateway did not shut down for project fixture setup')
                    seed_project_directory(aleph, args.project_workspace)
                    if args.project_board:
                        seed_project_board(aleph)
                    if args.project_members:
                        with sqlite3.connect(aleph / 'data' / 'security.db') as db:
                            db.executemany('''INSERT INTO users (user_id, display_name, status, created_at)
                                VALUES (?, ?, ?, 1700000000)''', [
                                ('u-s5-active', 'S5 active colleague', 'active'),
                                ('u-s5-inactive', 'S5 inactive colleague', 'deactivated'),
                            ])
                    if args.project_workspace_bind:
                        project_folder = (root / 'project-bind-fixture').resolve()
                        project_folder.mkdir()
                    if args.project_channels or args.project_channel_write:
                        with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
                            db.executemany('''INSERT INTO project_channel_bindings
                                (project_id, channel_id, peer_kind, peer_id, bound_by, bound_at, label)
                                VALUES (?, 's5-channel-fixture', 'group', ?, ?, 1700000000, ?)''', [
                                ('p-s5-visible', 'C-S5-ROOM', 'u-owner', 'S5 release channel'),
                                ('p-s5-private', 'C-S5-PRIVATE', 'u-s5-private', 'S5 private channel'),
                            ])
                    gateway.start()

                if args.scheduled_heartbeat:
                    require('Heartbeat timer loop: started' in (out / 'gateway.log').read_text(encoding='utf-8'),
                            'Heartbeat QA requires a running timer and execution adapter')

                web_port = port
                if args.reverse_proxy:
                    with (out / 'proxy.log').open('w', encoding='utf-8') as proxy_log:
                        proxy, web_port, certificate = start_reverse_proxy(root, port, proxy_log)
                if args.overview_baseline:
                    for job_id in [scheduled_job, *(f'{scheduled_job}-{index}' for index in range(1, 8))]:
                        seed_scheduled_run(cron_db, job_id, count=20)
                elif scheduled_job:
                    seed_scheduled_run(cron_db, scheduled_job)
                dashboard_member_ticket = None
                if args.dashboard:
                    with closing(sqlite3.connect(aleph / 'data' / 'security.db')) as db, db:
                        db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                   "VALUES ('u-overview-member', 'Overview member fixture', 'member', 'active', 1700000000)")
                    dashboard_member_ticket = pairing_ticket(args.server, root, env, 'u-overview-member')
                scheduled_member_ticket = None
                if args.scheduled_heartbeat:
                    with closing(sqlite3.connect(aleph / 'data' / 'security.db')) as db, db:
                        db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                   "VALUES ('u-scheduled-member', 'Scheduled Tasks member', 'member', 'active', 1700000000)")
                    scheduled_member_ticket = pairing_ticket(args.server, root, env, 'u-scheduled-member')
                log_member_ticket = None
                if args.gateway_logs:
                    log_dir = aleph / 'logs'
                    log_dir.mkdir(exist_ok=True)
                    log_path = log_dir / 'aleph-qa-fixture.log'
                    log_path.write_text(
                        '2026-12-07 12:00:00.000 INFO  qa: S5 synthetic info line\n'
                        '2026-12-07 12:00:01.000 WARN  qa: S5 synthetic warning line\n',
                        encoding='utf-8',
                    )
                    # Core selects the newest file while the Gateway keeps writing its own log.
                    fixture_mtime = time.time() + 3600
                    os.utime(log_path, (fixture_mtime, fixture_mtime))
                    with closing(sqlite3.connect(aleph / 'data' / 'security.db')) as db, db:
                        db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                   "VALUES ('u-s5-log-member', 'S5 log reader fixture', 'member', 'active', 1700000000)")
                    log_member_ticket = pairing_ticket(args.server, root, env, 'u-s5-log-member')
                agents_member_ticket = None
                if args.agent_files:
                    with sqlite3.connect(aleph / 'data' / 'security.db') as db:
                        db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                   "VALUES ('u-agents-member', 'Agents member fixture', 'member', 'active', 1700000000)")
                    agents_member_ticket = pairing_ticket(args.server, root, env, 'u-agents-member')
                memory_member_ticket = None
                if args.memory_settings:
                    with closing(sqlite3.connect(aleph / 'data' / 'security.db')) as db, db:
                        db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                   "VALUES ('u-memory-settings-member', 'Memory settings member fixture', 'member', 'active', 1700000000)")
                    memory_member_ticket = pairing_ticket(args.server, root, env, 'u-memory-settings-member')
                download_member_ticket = None
                if args.conversation_files:
                    with sqlite3.connect(aleph / 'data' / 'security.db') as db:
                        db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                   "VALUES ('u-s5-download-member', 'S5 download reader fixture', 'member', 'active', 1700000000)")
                    download_member_ticket = pairing_ticket(args.server, root, env, 'u-s5-download-member')
                project_chat_tickets = None
                if args.project_chat:
                    users = ('u-s5-room-member', 'u-s5-room-outsider')
                    with sqlite3.connect(aleph / 'data' / 'security.db') as db:
                        db.executemany('INSERT INTO users (user_id, display_name, role, status, created_at) '
                                       "VALUES (?, ?, 'member', 'active', 1700000000)", [(user, user) for user in users])
                    project_chat_tickets = dict(zip(('member', 'outsider'),
                                                    [pairing_ticket(args.server, root, env, user) for user in users]))
                # Web: the same TSX source from /v1/panel/ in Chrome.
                if args.agent_catalog or preview_usage:
                    seed_agent_teams(aleph)
                if preview_usage:
                    with sqlite3.connect(aleph / 'data' / 'state.db') as state:
                        state.execute('PRAGMA foreign_keys=ON')
                        state.execute('''INSERT INTO agent_tasks
                            (id,parent_session_id,agent_id,task_prompt,status,risk_level,created_at,updated_at)
                            VALUES ('qa-usage','qa-usage-session','main','QA usage sample','Completed','Low',1,1)''')
                        sample = dict(agent_id='main', input_tokens=382, output_tokens=176, thinking_tokens=19,
                                      cache_read_tokens=7, cache_creation_tokens=2)
                        state.execute('''INSERT INTO task_traces(task_id,step_index,event_kind,event_json,timestamp)
                            VALUES ('qa-usage',0,'provider_usage',?,1)''', (json.dumps(sample),))
                identity_file = aleph / 'agents' / 'main' / 'IDENTITY.md'
                if args.agent_file_create and identity_file.exists():
                    identity_file.rename(root / 'generated-identity.md')
                legacy_credentials = None
                if args.legacy_credentials:
                    token = subprocess.run(
                        [str(args.server), 'bootstrap-token'], cwd=root, env=env,
                        check=True, capture_output=True, text=True, timeout=30,
                    ).stdout.strip()
                    legacy_credentials = {'token': token, 'ticket': pairing_ticket(args.server, root, env)}
                fixture = {
                    'origin': f'https://127.0.0.1:{web_port}',
                    'legacy_credentials': legacy_credentials,
                    'certificate': certificate.read_text(encoding='utf-8'),
                    'ticket': pairing_ticket(args.server, root, env),
                    'out': str(out),
                    'nebula': args.nebula,
                    'nebula_conflict_file': str(aleph / 'memory/note/main__u-owner/reference/nebula-098.md')
                    if args.nebula_conflict else None,
                    'curated_memory_file': str(aleph / 'agents' / 'main__u-owner' / 'MEMORY.md')
                    if args.nebula == 'normal' else None,
                    'agent_files': args.agent_files,
                    'agents_member_ticket': agents_member_ticket,
                    'agent_file_edit': args.agent_file_edit,
                    'agent_catalog': args.agent_catalog,
                    'agent_manage': args.agent_manage,
                    'dashboard': args.dashboard,
                    'dashboard_member_ticket': dashboard_member_ticket,
                    'scheduled_member_ticket': scheduled_member_ticket,
                    'scheduled_job': scheduled_job,
                    'scheduled_job_toggle': args.scheduled_job_toggle,
                    'scheduled_job_action': args.scheduled_job_action,
                    'scheduled_job_editor': args.scheduled_job_editor,
                    'scheduled_heartbeat': args.scheduled_heartbeat,
                    'usage': args.usage,
                    'gateway_logs': args.gateway_logs,
                    'preview_bookmarks': args.preview_bookmarks,
                    'viewport_width': args.viewport_width,
                    'log_member_ticket': log_member_ticket,
                    'download_member_ticket': download_member_ticket,
                    'gateway_behavior': args.gateway_behavior,
                    'provider_settings': args.provider_settings,
                    'embedding_settings': args.embedding_settings,
                    'execution_settings': args.execution_settings,
                    'security_settings': args.security_settings,
                    'skill_settings': args.skill_settings,
                    'memory_settings': args.memory_settings,
                    'memory_member_ticket': memory_member_ticket,
                    'session_history': args.session_history,
                    'session_preview': args.session_preview,
                    'session_tool_outputs': args.session_tool_outputs,
                    'subagents': args.subagents,
                    'projects': with_projects,
                    'project_workspace': args.project_workspace,
                    'project_rename': args.project_rename,
                    'project_archive': args.project_archive,
                    'project_members': args.project_members,
                    'project_folder': str(project_folder) if project_folder else None,
                    'project_channels': args.project_channels or args.project_channel_write,
                    'project_channel_write': args.project_channel_write,
                    'project_memory': args.project_memory,
                    'project_board': {
                        'prompt': fixture_provider.PROJECT_BOARD_PROMPT,
                        'goal': fixture_provider.PROJECT_BOARD_GOAL,
                        'loop': fixture_provider.PROJECT_BOARD_LOOP,
                        'reply': fixture_provider.PROJECT_BOARD_REPLY,
                    } if args.project_board else None,
                    'project_create': args.project_create,
                    'project_chat_reply': fixture_provider.REPLY if args.project_chat else None,
                    'project_chat_tickets': project_chat_tickets,
                    'chat_model_reply': fixture_provider.REPLY if args.chat_model else None,
                    'chat_reasoning_reply': fixture_provider.REPLY if args.chat_reasoning else None,
                    'settled_thoughts_reply': fixture_provider.REPLY if args.settled_thoughts else None,
                    'chat_cache_reply': fixture_provider.REPLY if args.chat_cache else None,
                    'conversation_exports_reply': fixture_provider.REPLY if args.conversation_exports else None,
                    'chat_halt_prompt': halt_prompt if args.chat_halt else None,
                    'chat_approval_file': fixture_provider.APPROVAL_FILE if args.chat_approval else None,
                    'phone_alerts': args.phone_alerts,
                    'approval_only': args.approval_only,
                    'approval_decision': 'deny' if args.deny_approval else args.approval_action,
                    'chat_attachment': {'name': fixture_provider.ATTACHMENT_FILE, 'text': fixture_provider.ATTACHMENT_CONTENT,
                                        'image': fixture_provider.ATTACHMENT_IMAGE,
                                        'image_base64': fixture_provider.ATTACHMENT_IMAGE_BASE64,
                                        'reply': fixture_provider.ATTACHMENT_REPLY,
                                        'jpeg': {'name': 's5-attachment-image.jpg',
                                                 'data': '/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgICAgMCAgIDAwMDBAYEBAQEBAgGBgUGCQgKCgkICQkKDA8MCgsOCwkJDRENDg8QEBEQCgwSExIQEw8QEBD/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AVN//2Q=='}
                                        if args.conversation_files else None,
                                        'markdown': {'name': 's5-attachment-notes.md',
                                                     'text': '# Review notes\n\n**Approved for the fixture.**\n'}
                                        if args.conversation_files else None} if args.chat_attachments else None,
                    'conversation_files': args.conversation_files,
                    'agent_settings': args.agent_settings,
                    'agent_file_create': args.agent_file_create,
                    'observation_db': (seed_observation(aleph, args.team_task_activity or args.teams_workspace,
                                                        review=args.teams_workspace)
                                       if args.observation or args.team_details or args.team_task_activity or args.teams_workspace or args.teams_board_profile else None),
                    'teams_workspace': args.teams_workspace,
                    'teams_board_profile': args.teams_board_profile,
                    'observe_tasks': args.observation,
                    'team_details': args.team_details,
                    'team_task_activity': args.team_task_activity,
                    'memory_raw': args.memory_raw,
                    'nebula_only': args.nebula_only,
                }
                if args.overview_baseline:
                    fixture['overview_benchmark'] = {
                        'baseline': str(args.overview_baseline), 'restored': str(args.web), 'served': str(web_override),
                    }
                fixture_path = root / 'web-fixture.json'
                fixture_path.write_text(json.dumps(fixture), encoding='utf-8')
                web = subprocess.run(
                    ['node', str(HERE / 'web-panel.cjs'), str(fixture_path)],
                    env={**os.environ, 'NODE_PATH': str(args.node_modules)},
                    capture_output=True, text=True, timeout=1200 if args.overview_baseline else 300,
                )
                (out / 'web.log').write_text(web.stdout + web.stderr, encoding='utf-8')
                require(web.returncode == 0, 'web driver failed; see web.log')
                if args.teams_workspace:
                    with sqlite3.connect(fixture['observation_db']) as db:
                        status = db.execute("SELECT status FROM coord_tasks WHERE id = 's5-review-task'").fetchone()
                        evidence = db.execute("SELECT body FROM coord_task_comments WHERE task_id = 's5-review-task'").fetchall()
                    require(status == ('completed',), 'Grounded approval did not persist')
                    require(('[grounding] kind=exit_code source=Release fixture verification value=0',) in evidence,
                            'Approval evidence was not recorded in the task trace')
                if args.memory_raw and gateway.endpoint:
                    report['raw_delete_ipc'] = verify_raw_delete_ipc(gateway.endpoint)
                if args.scheduled_job_toggle or args.scheduled_job_action:
                    with closing(sqlite3.connect(cron_db)) as db:
                        row = db.execute('SELECT enabled, data FROM cron_jobs WHERE id = ?',
                                         (scheduled_job,)).fetchone()
                    if args.scheduled_job_action == 'delete':
                        require(row is None, 'Deleted scheduled job still exists in SQLite')
                    else:
                        require(row is not None and row[0] == 1 and json.loads(row[1])['enabled'] is True,
                                'Enabled scheduled job did not persist in the Cron store')
                        if args.scheduled_job_action == 'run':
                            state = json.loads(row[1])['state']
                            require(state['manual_trigger_pending'] and state['next_run_at_ms'] > 0,
                                    'Manual run was not persisted as pending')
                if args.scheduled_job_editor:
                    with closing(sqlite3.connect(cron_db)) as db:
                        row = db.execute('SELECT name, enabled, data FROM cron_jobs WHERE id <> ?',
                                         (scheduled_job,)).fetchone()
                    require(row is not None and row[0] == 'S5 created reminder revised' and row[1] == 0,
                            'Scheduled job name and disabled state did not persist')
                    data = json.loads(row[2])
                    require(data['schedule_kind'] == {'kind': 'at', 'at': 1893456000000, 'delete_after_run': True},
                            'Scheduled date changed during metadata edit')
                    require(data['prompt'] == 'Synthetic schedule editor prompt' and data['tags'] == ['qa', 's5'],
                            'Scheduled job content did not persist')
                    require(data.get('failure_alert') is None, 'Cleared failure alert still exists in SQLite')
                if args.agent_file_edit:
                    edited_file = aleph / 'agents' / 'main' / 'S5-QA.md'
                    require(edited_file.read_text(encoding='utf-8') == 'Updated S5 persona contents\nSecond line',
                            'Agent file edit did not persist on disk')
                if args.agent_file_create:
                    require(identity_file.read_bytes() == b'', 'Expected an empty canonical identity file')
                if args.agent_settings:
                    config = tomllib.loads((aleph / 'config.toml').read_text(encoding='utf-8'))
                    agent = next(row for row in config['agents']['list'] if row['id'] == 'main')
                    require(agent['identity']['description'] == 'S5 settings description', 'Agent description did not persist')
                    require('model' not in agent, 'Agent model override remained after restoring the system default')
                    require('allowed_users' not in agent, 'Agent admission restriction remained after clearing the list')
                if args.agent_manage:
                    require(not (aleph / 'agents' / 's5-qa-created').exists(), 'Deleted Agent persona directory remains live')
                    require('s5-qa-created' not in (aleph / 'config.toml').read_text(encoding='utf-8'),
                            'Deleted Agent remains in the persisted configuration')
                if args.project_rename:
                    with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
                        row = db.execute('SELECT name FROM projects WHERE id = ?', ('p-s5-visible',)).fetchone()
                    require(row == ('S5 shared project revised',), 'Project rename did not persist')
                if args.project_archive:
                    with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
                        status = db.execute('SELECT status FROM projects WHERE id = ?', ('p-s5-visible',)).fetchone()
                        roster = db.execute('SELECT user_id FROM project_members WHERE project_id = ?',
                                            ('p-s5-visible',)).fetchall()
                    require(status == ('archived',), 'Project archive did not persist')
                    require(roster == [('u-owner',)], 'Archived project roster changed')
                if args.project_members:
                    with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
                        roster = db.execute('SELECT user_id FROM project_members WHERE project_id = ?',
                                            ('p-s5-visible',)).fetchall()
                    require(roster == [('u-owner',)], 'Final project roster did not persist')
                if args.project_create:
                    with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
                        rows = db.execute('''SELECT p.owner_user_id, p.workspace_path, p.status, m.user_id
                            FROM projects p JOIN project_members m ON p.id = m.project_id
                            WHERE p.name = ?''', ('S5 new project fixture',)).fetchall()
                    require(rows == [('u-owner', None, 'active', 'u-owner')],
                            'created project and owner membership did not persist together')
                if args.project_workspace_bind:
                    with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
                        workspace = db.execute('SELECT workspace_path FROM projects WHERE id = ?',
                                               ('p-s5-visible',)).fetchone()
                    require(workspace == (None,), 'Cleared workspace path did not persist')
                if args.gateway_behavior:
                    config = tomllib.loads((aleph / 'config.toml').read_text(encoding='utf-8'))
                    require(config.get('behavior', {}).get('output_mode') == 'instant',
                            'Gateway reply delivery mode was not persisted')

                if args.memory_settings:
                    saved_config = tomllib.loads((aleph / 'config.toml').read_text())
                    require(saved_config['memory']['enabled'] is True, 'Memory activation did not persist')
                    require(saved_config['policies']['memory']['compression']['turn_threshold'] == 23,
                            'Memory compression threshold did not persist')
                if args.skill_settings:
                    skill_config = tomllib.loads((aleph / 'data' / 'skills.toml').read_text())
                    saved = skill_config['entries']['s5-persona-check']
                    assert saved == {'enabled': False, 'scope_override': 'standalone'}, saved
                if args.embedding_settings:
                    saved = tomllib.loads((aleph / 'config.toml').read_text(encoding='utf-8'))
                    require(saved['memory']['embedding']['active_provider_id'] == 's5-embed-secondary',
                            'The Gateway did not persist the selected embedding provider')
                if args.provider_settings:
                    config = tomllib.loads((aleph / 'config.toml').read_text(encoding='utf-8'))
                    require(config.get('general', {}).get('default_provider') == 's5-secondary',
                            'Default provider was not persisted')

                web_report = json.loads((out / 'web-report.json').read_text(encoding='utf-8'))
                if args.execution_settings:
                    limits = next(step for step in web_report['steps'] if step['name'] == 'execution_settings')
                    config = tomllib.loads((aleph / 'config.toml').read_text(encoding='utf-8'))
                    execution = config.get('execution', {})
                    require(execution.get('default_timeout_secs') == limits['timeout'],
                            'Execution timeout was not persisted')
                if args.security_settings:
                    receipt = next(step for step in web_report['steps'] if step['name'] == 'security_settings')
                    settings = tomllib.loads((aleph / 'config.toml').read_text(encoding='utf-8'))
                    require(settings['security']['custom_blocked'] == [{'pattern': receipt['pattern']}],
                            'The structured Shell rule was not persisted')
                    require(settings['sandbox']['rate_limit']['read']['max_requests'] == receipt['rate'],
                            'The structured Sandbox rate limit was not persisted')
                if args.chat_approval:
                    files = list(root.rglob(fixture_provider.APPROVAL_FILE))
                    if args.deny_approval or args.approval_action == 'cancel':
                        require(not files, 'Unapproved fixture write reached the isolated workspace')
                    else:
                        require(len(files) == 1 and files[0].read_text(encoding='utf-8') == fixture_provider.APPROVAL_CONTENT,
                                'Approved fixture write did not reach the isolated workspace')
                if args.chat_attachments:
                    attachment_step = next(step for step in web_report['steps'] if step['name'] == 'chat_attachments')
                    artifacts = [(path, json.loads(path.read_text(encoding='utf-8')))
                                 for path in (aleph / 'data' / 'artifacts').rglob('*.json')]
                    matches = [(path, record) for path, record in artifacts
                               if record.get('session_key') == attachment_step['sessionKey'] and record.get('origin') == 'inbound']
                    saved = {record['filename']: path.with_suffix('.bin').read_bytes() for path, record in matches}
                    expected = {fixture_provider.ATTACHMENT_FILE: fixture_provider.ATTACHMENT_CONTENT.encode('utf-8'),
                                fixture_provider.ATTACHMENT_IMAGE: base64.b64decode(fixture_provider.ATTACHMENT_IMAGE_BASE64)}
                    markdown = fixture['chat_attachment']['markdown']
                    if markdown:
                        expected[markdown['name']] = markdown['text'].encode('utf-8')
                    jpeg = fixture['chat_attachment']['jpeg']
                    if jpeg:
                        expected[jpeg['name']] = base64.b64decode(jpeg['data'])
                    require(len(matches) == len(expected) and saved == expected,
                            'The Gateway did not archive exactly the selected attachment bytes for the conversation')
                    require('attachment_image_received=True' in (out / 'provider.log').read_text(encoding='utf-8'),
                            'The provider did not receive the selected PNG image')
                if args.chat_model:
                    requested = (out / 'provider.log').read_text(encoding='utf-8').splitlines()
                    require('model=qa-s5-alternate' in requested, 'Provider did not receive the selected model')
                if args.project_chat:
                    chat = next(step for step in web_report['steps'] if step['name'] == 'project_chat')
                    with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
                        claimed = db.execute('SELECT current_session_key FROM projects WHERE id = ?',
                                             (chat['projectId'],)).fetchone()
                    require(claimed == (chat['sessionKey'],), 'Project conversation claim did not persist')
                if args.project_channel_write:
                    with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
                        bindings = db.execute('''SELECT project_id, peer_id FROM project_channel_bindings
                            WHERE channel_id = 's5-channel-fixture' ORDER BY project_id''').fetchall()
                    require(bindings == [('p-s5-private', 'C-S5-PRIVATE'), ('p-s5-visible', 'C-S5-ROOM')],
                            'Unbinding did not preserve the two independent fixture conversations')
                if desktop is not None and key is not None:
                    web_key = next(step['key'] for step in web_report['steps'] if step['name'] == 'layout_edited')
                    report['subject_matches_desktop'] = web_key.rsplit(':', 1)[1] == key.rsplit(':', 1)[1]
                if args.approval_only:
                    expected = 'phone_alerts_execution_approval' if args.phone_alerts else 'chat_execution_approval'
                    steps = [step for step in web_report['steps'] if step['name'] == expected]
                    require(len(steps) == 1 and steps[0]['width'] == (args.viewport_width or 390),
                            'Missing approval receipt for the requested surface and viewport')
                    decision = fixture['approval_decision']
                    require(steps[0].get('decision') == decision, 'Unexpected approval decision')
                    effect = 'no workspace write' if decision in ('deny', 'cancel') else 'workspace write'
                    print(f"PASS web: paired {expected} at {steps[0]['width']}px, {decision}, verified {effect}", flush=True)
                elif args.legacy_credentials:
                    print('PASS web: legacy ticket exchange, replay rejection, shared token removal and same-origin pairing', flush=True)
                elif preview_behavior:
                    print('PASS web: legacy Behavior bookmark, navigation history and persisted reply delivery', flush=True)
                elif preview_settings:
                    print('PASS web: legacy Settings bookmark, navigation history and scoped Core effects', flush=True)
                elif preview_usage:
                    print('PASS web: legacy Usage bookmark, navigation history and scoped team totals', flush=True)
                elif args.preview_bookmarks and args.agent_files:
                    assert any(step['name'] == 'legacy_agent_bookmark' for step in web_report['steps'])
                    print('PASS web: legacy Agent Files bookmark and workspace file contents', flush=True)
                elif preview_memory:
                    print('PASS web: legacy Memory bookmark, pairing, reload and navigation history', flush=True)
                else:
                    print('PASS web: pairing, modules, layout restore, cookie loss', flush=True)
            finally:
                if proxy is not None:
                    report['proxy_exit'] = stop(proxy)
                if gateway.child is not None:
                    report['gateway_exit'] = gateway.stop()
    (out / 'report.json').write_text(f'{json.dumps(report, indent=2)}\n', encoding='utf-8')
    print(json.dumps(report), flush=True)


def desktop_nebula_action(desktop, native_view, fixture, evidence, *, from_menu=False):
    def action(pid):
        image = desktop.out / 'desktop-nebula-probe.png'
        evidence['interaction_peak_rss_kib'] = desktop.rss_kib(pid)

        def visible_text(text, refresh_overview=False, language='read', *, exact=False):
            deadline = time.monotonic() + 45
            next_refresh = time.monotonic() + 2
            while time.monotonic() < deadline:
                evidence['interaction_peak_rss_kib'] = max(
                    evidence['interaction_peak_rss_kib'], desktop.rss_kib(pid))
                window = desktop.main_window(pid)
                require(window, 'the Nebula window disappeared')
                subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}', str(image)],
                               check=True, timeout=10)
                try:
                    observed = subprocess.check_output([native_view, language, image], text=True, timeout=25)
                except subprocess.TimeoutExpired:
                    continue
                rows = json.loads(observed)
                for row in rows:
                    if (row['text'].strip() == text if exact else text in row['text']):
                        return row
                if refresh_overview and time.monotonic() >= next_refresh:
                    refresh = next((row for row in rows if 'Refresh notes' in row['text'] or 'Refresh graph' in row['text']), None)
                    if refresh is not None:
                        click(refresh)
                        evidence['overview_refreshes'] += 1
                        next_refresh = time.monotonic() + 2
                time.sleep(0.25)
            raise RuntimeError(f'Nebula text was not visible: {text}')

        def click(row):
            subprocess.run([native_view, 'click', str(pid), str(row['x']), str(row['y'])],
                           check=True, timeout=10)

        if from_menu:
            # The workbench pins its page menu to the lower left of the fixture window.
            click({'x': 0.03, 'y': 0.977})
            click(visible_text('记忆', language='read-zh', exact=True))
        started = time.monotonic()
        if fixture == 'off':
            visible_text('memory_unavailable')
            evidence['runtime_unavailable'] = True
        else:
            total = 501 if fixture == 'dense' else 101
            evidence['overview_refreshes'] = 0
            visible_text(f'100 of {total} graph notes', refresh_overview=True)
            evidence['overview_observed_ms'] = round((time.monotonic() - started) * 1_000)
            click(visible_text('nebula-000'))
            visible_text('Personal note fixture only.')
            if fixture == 'dense':
                focus = visible_text('Show neighborhood')
                started = time.monotonic()
                click(focus)
                visible_text('500 notes in this neighborhood')
                evidence['focus_observed_ms'] = round((time.monotonic() - started) * 1_000)
        image.unlink()

    return action


def verify_desktop_identity(endpoint):
    with desktop_rpc(endpoint, name='desktop-identity-qa') as call:
        user = call('users.me', {})['user']
        require(user is not None and user['user_id'] == 'u-owner' and user['display_name'] == 'Owner',
                'users.me did not return the isolated desktop owner and display name')


def desktop_phases(desktop, gateway, phases, report, nebula, native_view=None, *, memory_menu=False):
    if memory_menu:
        gateway.start('gw-1.sock')
        for name in ('memory-nebula', 'memory-nebula-remount'):
            evidence = {}
            action = desktop_nebula_action(desktop, native_view, nebula, evidence, from_menu=True)
            phase = desktop.run(name, {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}, settle=3, action=action)
            phases.append({**phase, **evidence})
        report['desktop'] = {'phases': phases}
        print('PASS desktop: workbench Memory menu and relaunch', flush=True)
        return None

    # Desktop without a Desktop IPC target: an honest unavailable state.
    phases.append(desktop.run('unavailable', {}, settle=4))

    gateway.start('gw-1.sock')
    verify_desktop_identity(gateway.endpoint)
    phases.append(desktop.run('connected', {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}, settle=8))
    key, first = desktop.layout()
    shell_tabs = tabs('overview', 'sessions', 'chat', 'capabilities')
    require([tab for tab in first['order'] if tab in shell_tabs] == shell_tabs,
            'default desktop layout is not the shell module order')
    if nebula:
        require(tabs('memory-nebula')[0] in first['order'], 'Nebula capability was not published')
        desktop.write_layout(key, {**first, 'active': tabs('memory-nebula')[0]})
        evidence = {}
        action = desktop_nebula_action(desktop, native_view, nebula, evidence) if native_view else None
        phase = desktop.run('memory-nebula', {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)},
                            settle=0 if action else 8, action=action)
        phases.append({**phase, **evidence})

    # Open the Sessions module through the stored layout (the edit UI
    # itself is driven in Chrome and by `nsh test`).
    sessions = {**first, 'active': tabs('sessions')[0]}
    desktop.write_layout(key, sessions)
    phases.append(desktop.run('sessions', {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}, settle=8))
    require(desktop.layout() == (key, sessions), 'the shell rewrote the stored layout')

    # Reorder and hide while the shell is down, restart the Gateway on a
    # fresh socket path (as every Desktop IPC start does), and relaunch.
    edited = {
        'version': 1,
        'order': tabs('capabilities', 'overview', 'sessions', 'chat')
        + [tab for tab in first['order'] if tab not in shell_tabs],
        'hidden': tabs('sessions'),
        'active': tabs('capabilities')[0],
    }
    desktop.write_layout(key, edited)
    require(gateway.stop() == 0, 'Gateway did not stop cleanly between desktop runs')
    gateway.start('gw-2.sock')
    phases.append(desktop.run('restored', {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}, settle=8))
    require(desktop.layout() == (key, edited),
            'the layout key or the stored layout changed across a Gateway restart')
    report['desktop'] = {
        'phases': phases,
        'layout_key': key,
        'default_layout': first,
        'restored_layout': edited,
    }
    print('PASS desktop: unavailable, connected, restored after relaunch and Gateway restart', flush=True)
    return key


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--skills-provider', type=Path,
                        help='stage a built Skills provider next to the disposable Gateway')
    parser.add_argument('--shell', type=Path, help='aleph-nsh-shell built with --features tsx-panel')
    parser.add_argument('--web-only', action='store_true', help='skip macOS desktop; run real Chromium Web v1')
    parser.add_argument('--legacy-credentials', action='store_true',
                        help='verify the legacy credential URLs and candidate pairing on the same origin')
    parser.add_argument('--overview-baseline', type=Path,
                        help='benchmark this prior Web package against --web on the same disposable Gateway')
    parser.add_argument('--viewport-width', type=int, choices=(390, 1100),
                        help='set the initial Chromium viewport independently of the test scenario')
    parser.add_argument('--reverse-proxy', action='store_true', help='terminate HTTPS at a local Go proxy')
    parser.add_argument('--observation', action='store_true', help='exercise task recovery with isolated SQLite writes')
    parser.add_argument('--dashboard', action='store_true', help='verify Dashboard navigation, metrics, and the Core runtime inventory')
    parser.add_argument('--scheduled-jobs', action='store_true', help='verify a disabled Core job and its scoped run history')
    parser.add_argument('--scheduled-job-toggle', action='store_true', help='enable the isolated fixture job and verify persistence')
    parser.add_argument('--scheduled-job-action', choices=('run', 'delete'), help='verify a manual queue or confirmed deletion in SQLite')
    parser.add_argument('--scheduled-job-editor', action='store_true', help='create and edit an isolated one-shot job')
    parser.add_argument('--scheduled-heartbeat', action='store_true', help='exercise Heartbeat writes, run history, and live changes')
    parser.add_argument('--usage', action='store_true', help='verify live Core lane and run-slot occupancy')
    parser.add_argument('--gateway-logs', action='store_true', help='verify filters on a synthetic log file in the fixture profile')
    parser.add_argument('--preview-bookmarks', action='store_true',
                        help='test the legacy URL for the selected preview surface, defaulting to Memory')
    parser.add_argument('--gateway-behavior', action='store_true', help='verify the Gateway reply mode through Settings and persisted TOML')
    parser.add_argument('--execution-settings', action='store_true', help='verify an execution timeout patch and persisted TOML')
    parser.add_argument('--security-settings', action='store_true', help='verify structured Shell and Sandbox settings and persisted TOML')
    parser.add_argument('--provider-settings', action='store_true', help='verify redacted provider reads and a persisted default provider switch')
    parser.add_argument('--embedding-settings', action='store_true', help='verify the redacted embedding directory and persisted active selection')
    parser.add_argument('--subagents', action='store_true', help='verify the scoped subagent tree with an idle Gateway')
    parser.add_argument('--projects', action='store_true', help='verify the scoped project directory and room overview')
    parser.add_argument('--project-workspace', action='store_true', help='verify the project directory and scoped workspace text preview')
    parser.add_argument('--project-rename', action='store_true', help='verify the project directory and persist a new fixture room name')
    parser.add_argument('--project-archive', action='store_true', help='archive an isolated project and verify its record and roster')
    parser.add_argument('--project-members', action='store_true', help='add and remove an isolated member and verify the roster')
    parser.add_argument('--project-workspace-bind', action='store_true', help='bind an isolated Gateway folder then verify unbinding')
    parser.add_argument('--project-channels', action='store_true', help='verify the selected project’s channel bindings')
    parser.add_argument('--project-channel-write', action='store_true',
                        help='bind and unbind a synthetic conversation in the selected project')
    parser.add_argument('--project-memory', action='store_true',
                        help='verify that project notes exclude organization and other room notes')
    parser.add_argument('--project-chat', action='store_true', help='verify the first turn and reopen the claimed project chat')
    parser.add_argument('--team-details', action='store_true', help='verify the admitted team roster and separate task read')
    parser.add_argument('--team-task-activity', action='store_true', help='verify scoped task runs, comments, and events')
    parser.add_argument('--teams-workspace', action='store_true', help='verify Teams navigation and persisted Gateway operations')
    parser.add_argument('--teams-board-profile', action='store_true', help='measure shared Teams board, Plan, and Replay paths through the browser')
    parser.add_argument('--project-board', action='store_true', help='verify one project’s scoped board and team tasks')
    parser.add_argument('--project-create', action='store_true', help='create an isolated project and verify its owner roster')
    parser.add_argument('--agent-files', action='store_true', help='exercise Agent file browsing with a synthetic persona file')
    parser.add_argument('--agent-file-edit', action='store_true', help='save and verify an edit to the synthetic persona file')
    parser.add_argument('--agent-file-create', action='store_true', help='create an empty canonical identity file in the fixture')
    parser.add_argument('--agent-settings', action='store_true', help='save and verify Agent identity, model and admission settings')
    parser.add_argument('--agent-catalog', action='store_true', help='exercise Agent channel, team and skill configuration views')
    parser.add_argument('--agent-manage', action='store_true', help='create, rename, set default and delete a synthetic Agent')
    parser.add_argument('--memory-raw', action='store_true', help='verify scoped raw memory list and search')
    parser.add_argument('--skill-settings', action='store_true', help='verify Core-backed Skill enablement and scope settings')
    parser.add_argument('--chat-halt', action='store_true', help='verify the actual Core iteration cap in Chat')
    parser.add_argument('--chat-cache', action='store_true', help='verify per-call cache usage in the current Chat')
    parser.add_argument('--chat-model', action='store_true', help='verify the selected Chat model reaches the fixture provider')
    parser.add_argument('--chat-reasoning', action='store_true', help='verify first-turn and saved Chat reasoning depth')
    parser.add_argument('--chat-approval', action='store_true', help='verify an isolated execution approval and its file effect')
    parser.add_argument('--phone-alerts', action='store_true', help='resolve the isolated approval from Phone More → Alerts')
    parser.add_argument('--approval-action', choices=('allow-once', 'allow-session', 'cancel'), default='allow-once')
    parser.add_argument('--deny-approval', action='store_true', help='deny the isolated write in --approval-only and verify no effect')
    parser.add_argument('--approval-only', action='store_true', help='focus the paired Web run on approval and its isolated file effect')
    parser.add_argument('--settled-thoughts', action='store_true', help='verify persisted thought blocks and their scoped translation')
    parser.add_argument('--chat-attachments', action='store_true', help='verify the selected Chat files reach the Gateway and image provider')
    parser.add_argument('--conversation-exports', action='store_true', help='download the complete fixture session as HTML and Markdown')
    parser.add_argument('--conversation-files', action='store_true', help='verify the scoped file list and text, Markdown, PNG and JPEG previews')
    parser.add_argument('--memory-settings', action='store_true', help='verify persisted Gateway memory enablement')
    parser.add_argument('--session-history', action='store_true', help='verify scoped archived session summary pagination')
    parser.add_argument('--session-preview', action='store_true', help='also verify an archived transcript preview')
    parser.add_argument('--session-tool-outputs', action='store_true', help='also verify an archived tool output preview')
    parser.add_argument('--nebula', choices=('normal', 'dense', 'off'), help='exercise Memory Nebula with isolated files')
    parser.add_argument('--nebula-conflict', action='store_true', help='change the fixture note between draft creation and save in the normal case')
    parser.add_argument('--nebula-only', action='store_true', help='after pairing, run the selected Nebula scenario directly')
    parser.add_argument('--web', type=Path, required=True, help='interfaces/panel/out-web/Aleph Panel')
    parser.add_argument('--web-source-sha', help='source SHA used when building --web, to record with the asset digests')
    parser.add_argument('--web-source-dirty', action='store_true', help='the --web build included uncommitted source changes')
    parser.add_argument('--embedded-web', action='store_true',
                        help='serve the Core-embedded Web assets and use --web for the reference digest only')
    parser.add_argument('--winlist', type=Path, help='compiled winlist.swift')
    parser.add_argument('--native-view', type=Path, help='compiled qa/nsh_s3_chat/native-view.swift for native Nebula checks')
    parser.add_argument('--desktop-memory-menu', action='store_true', help='open Memory via the native workbench menu')
    parser.add_argument('--node-modules', type=Path, required=True, help='node_modules holding playwright')
    parser.add_argument('--out', type=Path, required=True, help='new directory for evidence')
    args = parser.parse_args()
    if args.overview_baseline:
        if not args.web_only or args.embedded_web or not args.viewport_width:
            parser.error('--overview-baseline requires --web-only, directory Web assets and --viewport-width')
        args.dashboard = args.scheduled_jobs = args.gateway_logs = True
    if args.approval_action != 'allow-once' and (not args.approval_only or args.deny_approval or args.phone_alerts):
        parser.error('session grant and cancel require standalone approval-only')
    if args.deny_approval and not args.approval_only:
        parser.error('--deny-approval requires --approval-only')
    if args.approval_only and (not args.web_only or (args.phone_alerts and args.viewport_width == 1100)):
        parser.error('--approval-only requires --web-only and a phone viewport for --phone-alerts')
    args.chat_approval = args.chat_approval or args.phone_alerts or args.approval_only
    args.agent_files = args.agent_files or args.agent_file_edit or args.agent_file_create
    args.scheduled_job_toggle = args.scheduled_job_toggle or args.scheduled_job_action == 'run'
    args.scheduled_jobs = (args.scheduled_jobs or args.scheduled_job_toggle
                           or args.scheduled_job_action is not None or args.scheduled_job_editor)
    if args.legacy_credentials and (not args.web_only or not args.preview_bookmarks):
        parser.error('--legacy-credentials requires --web-only and --preview-bookmarks')
    if args.nebula_conflict and args.nebula != 'normal':
        parser.error('--nebula-conflict requires --nebula normal')
    if args.nebula_only and (not args.web_only or not args.nebula or args.memory_raw):
        parser.error('--nebula-only requires --web-only and --nebula, without --memory-raw')
    if args.desktop_memory_menu and (args.web_only or not (args.nebula and args.native_view)):
        parser.error('--desktop-memory-menu requires desktop, --nebula and --native-view')
    if not args.web_only and (sys.platform != 'darwin' or not (args.shell and args.winlist)):
        parser.error('desktop QA requires macOS, --shell and --winlist; use --web-only otherwise')
    for name in ('server', 'skills_provider', 'shell', 'web', 'overview_baseline', 'winlist', 'native_view', 'node_modules'):
        if path := getattr(args, name):
            setattr(args, name, path.resolve(strict=True))
    args.session_preview = args.session_preview or args.session_tool_outputs
    if args.session_preview:
        args.session_history = True
    receipt(args)


if __name__ == '__main__':
    main()
