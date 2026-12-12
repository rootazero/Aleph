"""Exercise per-instance discovery and settings reload on a scratch Gateway."""
import asyncio
import json
import os
import sys

import websockets

GATEWAY, SEARX_PORT = sys.argv[1:3]
SEARCH = 'aleph/search/providers'
CHANNEL = 'aleph/gateway/channels'


async def verify():
    for attempt in range(90):
        try:
            _, writer = await asyncio.open_connection('127.0.0.1', int(GATEWAY))
        except OSError:
            if attempt == 89:
                raise
            await asyncio.sleep(1)
        else:
            writer.close()
            await writer.wait_closed()
            break
    async with websockets.connect(f'ws://127.0.0.1:{GATEWAY}/ws', max_size=None) as ws:
        request_id = 0

        async def rpc(method, params):
            nonlocal request_id
            request_id += 1
            await ws.send(json.dumps({'jsonrpc': '2.0', 'id': request_id, 'method': method, 'params': params}))
            async with asyncio.timeout(15):
                while True:
                    message = json.loads(await ws.recv())
                    if message.get('id') != request_id:
                        continue
                    assert 'error' not in message, (method, message.get('error'))
                    return message['result']

        async def entries(namespace):
            result = await rpc('capabilities.describe', {'namespace': namespace})
            descriptors = [entry['descriptor'] for entry in result['capabilities']]
            assert all(item['kind'] == 'Resource' for item in descriptors)
            if namespace in (SEARCH, CHANNEL):
                assert all(item['namespace'] == namespace for item in descriptors)
            return descriptors

        await rpc('connect', {'client': 'qa-search-channel-capability', 'version': '1'})
        before = {item['id']: item for item in await entries(SEARCH)}
        channel_entries = await entries(CHANNEL)
        by_config_id = {entry['provider_status']['channel_id']: entry for entry in channel_entries}
        assert set(by_config_id) == {'qa-alpha', 'qa-beta'}, by_config_id.keys()
        assert all(item['provider_status']['state'] == 'disabled' for item in by_config_id.values())
        assert len({item['id'] for item in channel_entries}) == 2
        services = {entry['id']: entry for entry in await entries('aleph/gateway')}
        assert 'namespace' not in services[CHANNEL]
        assert await entries('aleph/gateway/channel') == []
        assert set(before) == {f'{SEARCH}/searxng'}, before.keys()
        assert before[f'{SEARCH}/searxng']['provider_status']['provider_type'] == 'searxng'
        print('PASS exact namespace, aggregate Channel, and two disabled instances', flush=True)

        reply = await rpc('search_config.update', {'patch': {'backends': [{
            'name': 'remote-office', 'provider_type': 'searxng',
            'base_url': f'http://{os.environ["QA_SEARX_HOST"]}:{SEARX_PORT}', 'allow_private_upstream': True,
        }]}})
        assert reply['success'], reply
        after = {item['id']: item for item in await entries(SEARCH)}
        assert set(after) == {f'{SEARCH}/searxng', f'{SEARCH}/remote-office'}, after.keys()
        assert after[f'{SEARCH}/searxng']['revision'] > before[f'{SEARCH}/searxng']['revision']
        print('PASS Search settings hot update creates a second same-type provider and advances the revision', flush=True)

        reply = await rpc('search_config.deleteBackend', {'name': 'remote-office'})
        assert reply['success'], reply
        assert {item['id'] for item in await entries(SEARCH)} == {f'{SEARCH}/searxng'}
        assert await entries(CHANNEL) == channel_entries
        print('PASS Search removal withdraws only that provider and leaves the Channel group intact', flush=True)


asyncio.run(verify())
