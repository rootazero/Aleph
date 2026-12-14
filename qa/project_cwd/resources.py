#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = ["websockets>=15"]
# ///
"""Exercise live project skill reads, command visibility and a real watcher reload."""
import argparse
import asyncio
import json
import os
from pathlib import Path
from unittest.mock import patch

import dual
from auto_mode_gateway import start_desktop
from nsh_s2_shell.run import stage_skill_gateway


class ReadSkill(dual.Turn):
    def reply(self, request):
        if self.sent:
            return super().reply(request)
        self.prompts.append(str(request['system']))
        self.sent.append('toolu_read_' + self.label)
        assert 'skill_read' in {t['name'] for t in request['tools']}
        call = self.sent[0], 'skill_read', {'skill_id': 'qa-test-cwd'}
        return dual.events(request, [call], self.answer)

    def check_read(self, expected):
        choices = ('CHI', 'PAR', 'BRV', 'BAD')
        seen = [name for name in choices if 'QA_SK_' + name in self.prompts[0]]
        assert seen == [expected], (self.label, seen)
        result = self.received[self.sent[0]]
        assert not result.get('is_error'), result
        bodies = [name for name in choices if 'Body_MARK_' + name in str(result['content'])]
        assert bodies == [expected], (self.label, bodies, result)


def populate(a, b):
    for base, tag in [(a.parent / '.aleph', 'PAR'), (a / '.agent', 'CHI'),
                      (b / '.Claude', 'BRV'), (a.parent / 'sibling/.claude', 'BAD')]:
        folder = base / 'skills/qa-test-cwd'
        folder.mkdir(parents=True)
        (folder / 'SKILL.md').write_text(f'''---
name: qa-test-cwd
description: QA_SK_{tag} current project
---
Body_MARK_{tag}
''')
    plugin = a.parent / '.Claude/plugins/qa-cwd-plugin'
    (plugin / '.claude-plugin').mkdir(parents=True)
    (plugin / '.claude-plugin/plugin.toml').write_text('name = "qa-cwd-plugin"\nversion = "1.0.0"\n')
    (plugin / 'commands').mkdir()
    (plugin / 'commands/qa-cwd-echo.md').write_text('---\ndescription: cwd-test\n---\nQA_TEST: $1\n')


async def reload_extensions(home):
    marker = 'qa-cwd-watcher.toml'
    (home / marker).write_text('changed = true\n')
    async with asyncio.timeout(15):
        while True:
            for log in home.rglob('aleph-server.log*'):
                lines = log.read_text(errors='replace').splitlines()
                for i, row in enumerate(lines):
                    if 'triggering full reload' in row and marker in row:
                        if any('Extension loading complete' in s for s in lines[i + 1:]):
                            return
            await asyncio.sleep(.05)


async def check_catalog(ipc, key, visible):
    rows = (await ipc('plugins.list', {'session_key': key}))['plugins']
    statuses = [row['status'] for row in rows if row['name'] == 'qa-cwd-plugin']
    assert statuses == (['blocked'] if visible else []), statuses
    commands = await ipc('commands.list', {'interface': 'panel', 'session_key': key})
    assert 'qa-cwd-echo' not in str(commands), commands


async def exercise(binary, skills, out):
    out.mkdir(exist_ok=False, parents=True)
    report = {'turns': {}, 'samples': {}}
    provider = dual.Provider(out)
    async with dual.profile(out, provider) as (home, _):
        server = stage_skill_gateway(home.parent, binary, skills)
        config = home / 'config.toml'
        text = config.read_text().replace('[skills.provider]\nenabled = false',
                                          '[skills.provider]\nenabled = true')
        config.write_text(text + '\n[execution]\nprompt_mode = "full"\n')
        a, b = dual.make_projects(home.parent)
        populate(a, b)
        # System cargo/rustc may be rustup shims. Keep their temporary TOML
        # outside the watched tree while exercising the real extension watcher.
        tools = {'RUSTUP_HOME': str(home.parent / 'rustup'), 'CARGO_HOME': str(home.parent / 'cargo')}
        with patch.dict(os.environ, tools), start_desktop(server, home, out) as (local, _):
            async def ipc(method, params):
                return await asyncio.to_thread(local, method, params)

            key = None
            for label, path, expected in [('alpha', a, 'CHI'), ('bravo', b, 'BRV'),
                                          ('root', a.parent, 'PAR'), ('child', a, 'CHI')]:
                if key:
                    current = await dual.directory(ipc, key)
                    changed = await dual.directory(ipc, key, 'switch', path=str(path),
                                                   expected_revision=current['revision'])
                    dual.selected(changed, path, b if path == b else a.parent)
                params = {'session_key': key} if key else {'initial_directory': str(path)}
                turn = ReadSkill(label)
                sent = await dual.send(ipc, provider, turn, **params)
                key = await dual.finish(ipc, provider, turn, sent, report, poll_interval=.2)
                turn.check_read(expected)
                await check_catalog(ipc, key, path != b)
                if label == 'alpha':
                    await reload_extensions(home)
                    await check_catalog(ipc, key, True)
                    report['watcher_reloaded'] = True
                print(label, expected, 'ok', flush=True)
        parts = dual.journal_partitions(home, report['turns'], dict.fromkeys(report['turns'], 1))
        assert parts['alpha'] == parts['root'] == parts['child'] != parts['bravo'], parts
        report['distinct_partitions'] = len({p[0] for p in parts.values()})
    (out / 'report.json').write_text(json.dumps(report, indent=2))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ('binary', 'skills', 'out'):
        parser.add_argument('--' + arg, type=Path, required=True)
    args = parser.parse_args()
    # Keep user-installed toolchain managers out of the temporary profile.
    if os.name == 'posix':
        os.environ['PATH'] = os.defpath
    asyncio.run(exercise(args.binary.resolve(), args.skills.resolve(), args.out.resolve()))
