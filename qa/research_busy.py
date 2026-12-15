"""Exercise queued, steered and forced input while a scripted Research turn is held."""
import argparse
from functools import partial
from pathlib import Path
import time
from unittest.mock import patch

import auto_mode_gateway as gateway
from research_dual import HOLD, ResearchModel

MARKER = 'qa_busy_follow_up'
# Which mode sees the follow-up, and at which boundary?
CASES = {
    'queue': ([('research', False), ('chat', True)], 'partial'),
    'steer': ([('research', True)], 'partial'),
    'force_insert': ([('chat', True)], 'paused'),
}


class HeldTurn(ResearchModel):
    def reply(self, body):
        self.request.step = None
        messages = str(body['messages'])
        system = str(body.get('system'))
        if HOLD not in messages or 'Usage mode:' not in system:
            return 'fixture answer'
        if not self.held.is_set():
            assert 'Usage mode: research' in system
            self.held.set()
            assert self.release.wait(15)
            # Supply a safe boundary where the running loop can consume steering.
            self.request.step = ('inspect_busy', 'research_contribute', {'kind': 'inspect'})
            return ''
        [mode] = [name for name in ('chat', 'research') if f'Usage mode: {name}' in system]
        self.steps.append((mode, MARKER in messages))
        return 'fixture response'


def replay(binary, out, action):
    expected, state = CASES[action]
    model = HeldTurn({})
    install = partial(gateway.install, tool_turn=model.tool_turn)
    with patch.object(gateway, 'install', install), gateway.desktop_core(
            binary, out, model.reply) as (rpc, *_):
        try:
            first = rpc('chat.send', dict(message=HOLD, mode='research', stream=True))
            session = dict(session_key=first['session_key'])
            assert model.held.wait(10)
            [initial] = rpc('research.list', session)['items']
            assert initial['state'] == 'running'
            options = {} if action == 'steer' else dict(queue_mode=action, mode='chat')
            if action == 'force_insert':
                options['interrupt_run_id'] = first['run_id']
            rpc('chat.send', dict(session, message=MARKER, stream=True, **options))
            if action == 'queue':
                [pending] = rpc('chat.history', session)['pending']
                assert pending['owned'] and pending['message'] == MARKER and not model.steps
        finally:
            model.release.set()
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            time.sleep(.3)
            history = rpc('chat.history', session)
            if not history['active_run'] and not history['pending'] and len(model.steps) >= len(expected):
                break
        else:
            raise AssertionError((action, model.steps))
        assert model.steps == expected, (action, model.steps)
        [final] = rpc('research.list', session)['items']
        assert final['state'] == state and final['study_id'] == initial['study_id'], final
        assert final['budget'] == initial['budget']
        print(action, model.steps, state)


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('Research checks require Python assertions')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    for case in CASES:
        replay(args.server.resolve(strict=True), args.output.resolve() / case, case)
