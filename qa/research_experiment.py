#!/usr/bin/env python3
"""Replay Auto, owner consent, native sandbox execution and private report export."""
import argparse
import json
import time
from functools import partial
from pathlib import Path
from unittest.mock import patch

import research_dual as dual


class ExperimentModel(dual.ResearchModel):
    approved = False

    def reply(self, body):
        self.request.step = None
        messages = body['messages']
        if 'Available modes:' in str(messages) and 'Context JSON:' in str(messages):
            return 'research'
        if 'Usage mode: research' not in str(body.get('system')):
            return 'fixture answer'
        index = len(self.steps)
        tool = 'research_contribute'
        if index == 0:
            action = {'kind': 'inspect'}
        elif index == 1:
            snapshot = self.inspect(messages, 0)
            self.cwd = snapshot['cwd']
            self.question_id = snapshot['questions'][0]['id']
            action = {'kind': 'experiment', 'plan': dict(
                baseline='printf 10', candidate='printf 8', metric='score', direction='lower',
                cwd=self.cwd, inputs=[], repetitions=1)}
        elif not self.approved:
            return 'Please review the plan.'
        elif index in (2, 3):
            tool = 'bash'
            action = {'cmd': 'printf 10' if index == 2 else 'printf 8', 'working_dir': self.cwd}
        elif index == 4:
            action = {'kind': 'inspect'}
        elif index == 5:
            snapshot = self.inspect(messages, 4)
            samples = snapshot['experiment']['samples']
            assert [s['value'] for s in samples] == [10, 8], samples
            assert all(s['exit_code'] == 0 and not s['simulated'] for s in samples)
            [source] = snapshot['sources']
            assert source['locator'].startswith('experiment:///') and source['private']
            action = dict(kind='finding', classification='direct', question_id=self.question_id,
                          dependencies=[source['id']], text='The output decreased from 10 to 8.')
        elif index == 6:
            action = {'kind': 'report', 'title': 'Measured fixture'}
        else:
            return 'Measurement complete.'
        self.request.step = (f'plan_{index}', tool, action)
        self.steps.append(action)
        return ''

    @staticmethod
    def inspect(messages, index):
        snapshot = json.loads(dual.tool_result(messages, f'plan_{index}'))
        return json.loads(snapshot) if isinstance(snapshot, str) else snapshot


def wait(rpc, session):
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        time.sleep(.8)
        history = rpc('chat.history', session)
        if not history['active_run']:
            return history['session']
    raise AssertionError('turn did not settle')


def run(binary, output):
    model = ExperimentModel({})
    install = partial(dual.gateway.install, tool_turn=model.tool_turn)
    with patch.object(dual.gateway, 'install', install), dual.dual.desktop_core(
            binary, output, model.reply) as (rpc, *_):
        start = rpc('chat.send', dict(message='Run a local experiment comparing two printf scores.', stream=True))
        session = {'session_key': start['session_key']}
        before = wait(rpc, session)
        assert before['mode_route']['mode'] == 'research' and not before.get('mode'), before
        [study] = rpc('research.list', session)['items']
        assert study['state'] == 'awaiting_approval' and study['budget']['experiments'] == 0
        model.approved = True
        study = rpc('research.update', dual.command(study, 'approve', kind='confirm_experiment',
                                                     id=study['decisions'][0]['id'], approve=True))
        rpc('research.update', dual.command(study, 'continue', kind='resume'))
        after = wait(rpc, session)
        final = rpc('research.get', dual.target(study))
        receipt = {'model': 'scripted', 'server_sha256': dual.sha256(binary),
                   'before': before.get('mode'), 'after': after.get('mode'), 'study': final}
        (output / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n')
        assert after.get('mode') == before.get('mode') and final['run_id'] != start['run_id'], after
        assert final['budget']['experiments'] == 2 and final['state'] == 'complete', final
        [report] = final['reports']
        assert report['private'] and 'Candidate' in report['content']
        export = rpc('research.update', dual.command(final, 'export', kind='export_report', id=report['id']))
        assert export['content'] == report['content'] and 'experiment:///' in export['content']
        print('Auto preserved, two real samples, private receipt cited and exported')


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('assertions required')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    run(args.binary.resolve(), args.output.resolve())
