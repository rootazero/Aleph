import unittest

from workbench_dual import require_live_peers


class WorkbenchDualTest(unittest.TestCase):
    def test_baseline_requires_two_live_peers(self):
        ipc = dict(channel='desktop_ipc', connection_id='ipc-1', server_id=100, subject='owner')
        web = dict(ipc, channel='gateway:network', connection_id='web-1')
        peers = [ipc, web]
        probes = []
        require_live_peers(peers, probes.append)
        self.assertEqual(probes, ['desktop_ipc', 'gateway:network'])

        for channel in probes:
            def disconnected(side):
                if side == channel:
                    raise ConnectionError(side)
            with self.subTest(disconnected=channel), self.assertRaises(ConnectionError):
                require_live_peers(peers, disconnected)
        peer_ids = [peer['connection_id'] for peer in peers]
        server_ids = [peer['server_id'] for peer in peers]
        self.assertEqual(len(set(peer_ids)), 2)
        self.assertEqual(len(set(server_ids)), 1)
        for invalid in ([ipc], [web], [dict(ipc, channel='gateway:network'), web],
                        [ipc, dict(web, connection_id='ipc-1')], [ipc, dict(web, server_id=101)],
                        [ipc, dict(web, subject='other')]):
            with self.subTest(peers=invalid), self.assertRaises(ValueError):
                require_live_peers(invalid, probes.append)
