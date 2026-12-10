#!/usr/bin/env python3
"""Replay Persona commands over a native Webhook companion."""

import argparse
import asyncio
from contextlib import closing
import json
from pathlib import Path
import shutil
import sqlite3
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'channels'))
from webhook_provider_lifecycle import (
    DEFAULT_PATH, HOST, SENDER, Fixtures, Rpc, configure, connect, http_status,
    select_provider, signature, socket_port, stage_provider,
)

REPLY = 'QA_PERSONA_WEBHOOK_REPLY'
CONVERSATION = 'qa-persona-channel'
CALLBACK = '/callback/default'


class PersonaFixtures(Fixtures):
    def __init__(self):
        super().__init__()
        self.coordinator_requests = 0

    async def respond_model(self, writer, request, text):
        if 'You are the Coordinator of a multi-persona group chat' in json.dumps(request):
            text = json.dumps({'respondents': [{'persona_id': 'reviewer', 'order': 1, 'guidance': ''}]})
            self.coordinator_requests += 1
        else:
            text = REPLY
        if request.get('stream', False):
            await super().respond_model(writer, request, text)
        else:
            answer = {'id': 'qa-message', 'type': 'message', 'role': 'assistant',
                      'model': request['model'], 'content': [{'type': 'text', 'text': text}],
                      'stop_reason': 'end_turn', 'usage': {'input_tokens': 4, 'output_tokens': 4}}
            self.respond(writer, json.dumps(answer).encode(), 'application/json')


async def replay(binary, companion, output, installation):
    output.mkdir(mode=0o700)
    installation.mkdir(mode=0o700)
    server = installation / binary.name
    shutil.copy2(binary, server)
    providers = installation / 'aleph-providers/webhook'
    stage_provider(providers, companion, 'qa-persona')
    select_provider(providers, 'qa-persona')
    fixtures = PersonaFixtures()
    async with await asyncio.start_server(fixtures.handle, HOST, 0) as http:
        fixture_port = http.sockets[0].getsockname()[1]
        port = socket_port()
        env = configure(output, port, fixture_port, True)
        aleph = Path(env['ALEPH_HOME'])
        with (aleph / 'config.toml').open('a') as config:
            config.write('\n[[personas]]\nid = "reviewer"\nname = "Reviewer"\n'
                         'system_prompt = "Provide a short review."\n')
        env.update(ANTHROPIC_API_KEY='qa-not-a-real-key', ANTHROPIC_MODEL='qa-model',
                   ANTHROPIC_BASE_URL=f'http://{HOST}:{fixture_port}')

        async def send(message_id, message, conversation=CONVERSATION):
            payload = {'id': message_id, 'sender_id': SENDER, 'conversation_id': conversation,
                       'message': message}
            status = await asyncio.to_thread(http_status, port, DEFAULT_PATH, payload)
            assert status == 200, (message_id, status)

        async def callback(contains, after=0, conversation=CONVERSATION):
            async with asyncio.timeout(20):
                while True:
                    for index, (path, signed, body) in enumerate(fixtures.callbacks[after:], after):
                        payload = json.loads(body)
                        if (path == CALLBACK and payload['conversation_id'] == conversation
                                and contains in payload['message']):
                            assert signed == signature(body), payload
                            return index, payload['message']
                    await asyncio.sleep(0.05)

        with (output / 'gateway.log').open('wb') as log:
            process = await asyncio.create_subprocess_exec(
                str(server), '--port', str(port), 'start', cwd=output, env=env, stdout=log, stderr=log,
            )
            try:
                async with await connect(process, port) as ws:
                    owner = Rpc(ws)
                    await owner.result('connect', {'client_type': 'cli'})
                    await send('qa-pairing', 'Pair this local fixture')
                    async with asyncio.timeout(12):
                        while True:
                            requests = (await owner.result('channel.pairing.list'))['requests']
                            pending = next((row for row in requests if row['channel'] == 'webhook'
                                            and row['sender_id'] == SENDER), None)
                            if pending:
                                await owner.result('channel.pairing.approve', {
                                    'channel': 'webhook', 'code': pending['code'],
                                })
                                break
                            await asyncio.sleep(0.05)
                    await send('qa-start', '/groupchat start --preset reviewer First channel round')
                    index, started = await callback('Group chat started!')
                    session = started.split('Session: ', 1)[1].splitlines()[0]
                    index, _ = await callback(REPLY, index + 1)
                    await send('qa-foreign', f'/groupchat continue {session} Wrong conversation', 'qa-other')
                    await callback('Session not found:', conversation='qa-other')
                    await send('qa-continue', f'/groupchat continue {session} Second channel round')
                    index, _ = await callback(REPLY, index + 1)
                    await send('qa-mention', f'/groupchat mention {session} @reviewer Third channel round')
                    index, _ = await callback(REPLY, index + 1)
                    await send('qa-end', '/groupchat end')
                    await callback('Group chat ended.', index + 1)
                    await owner.result('daemon.shutdown')
                await asyncio.wait_for(process.wait(), 25)
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()
                callbacks = [{'path': path, 'payload': json.loads(body)}
                             for path, _, body in fixtures.callbacks]
                (output / 'callbacks.json').write_text(json.dumps(callbacks, indent=2, ensure_ascii=False) + '\n')
            assert process.returncode == 0, process.returncode
        with closing(sqlite3.connect(aleph / 'data/state.db')) as db:
            rounds = [row[0] for row in db.execute('''SELECT round FROM group_chat_turns
                WHERE session_id = ? AND content = ? ORDER BY round''', (session, REPLY))]
        assert rounds == [1, 2, 3], rounds
        assert fixtures.coordinator_requests == 3, fixtures.coordinator_requests
        receipt = {'session_id': session, 'persisted_rounds': rounds, 'foreign_conversation_rejected': True,
                   'coordinator_requests': fixtures.coordinator_requests, 'gateway_exit': process.returncode}
        rendered = json.dumps(receipt, indent=2)
        (output / 'report.json').write_text(rendered + '\n')
        print(rendered)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--companion', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True, help='new directory for evidence')
    parser.add_argument('--installation', type=Path, required=True,
                        help='new directory inside an operator-owned, private installation path')
    args = parser.parse_args()
    asyncio.run(replay(args.server.resolve(), args.companion.resolve(), args.out.resolve(),
                       args.installation.resolve()))


if __name__ == '__main__':
    main()
