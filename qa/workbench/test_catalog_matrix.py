import json
import sys
import unittest
from unittest.mock import Mock, patch

from websockets.exceptions import ConnectionClosed

import adaptive
import production_clients as clients

sys.path.insert(0, str(adaptive.HERE.parent))
import catalog_matrix as matrix


class CatalogMatrix(unittest.TestCase):
    def test_catalog_version_matrix(self):
        for core in (1, 2):
            for request, version in [([], 0), ([2], 0), ([1], 1), ([1, 2], core)]:
                features = [f'workspace_catalog_v{v}' for v in request]
                grant = [f'workspace_catalog_v{v}' for v in range(1, version + 1)]
                self.assertEqual(clients.check_catalog(features, grant, core), version)
                with self.assertRaises(AssertionError):
                    clients.check_catalog(features, grant + ['workspace_catalog_v92'], core)

    def test_real_offer_and_grant_are_independent_of_modern(self):
        for client, server in [(1, 1), (1, 2), (2, 1), (2, 2)]:
            offered = ['workspace_catalog_v1', 'workspace_catalog_v2'][:client]
            row = dict(state='connected', error=None, negotiated=True, native=True, tray=True,
                       offered=offered, granted=offered[:server])
            run = dict(new_client=True, new_core=True, catalog_client=True, order=['desktop_ipc'])
            row['wire'] = clients.expected_views(run)
            row['workspace'] = dict.fromkeys(row['wire'], 'enabled')
            with patch('production_clients.subprocess.run') as probe:
                probe.return_value.stdout = json.dumps(row)
                archive = dict(revision='test', modern=True, catalog_version=client)
                clients.verify_clients(archive, run, 'ipc', None, None, None, catalog_version=server)
                self.assertEqual(run['production']['desktop_ipc']['catalog_version'], min(client, server))
                archive['catalog_version'] = 3 - client
                with self.assertRaises(AssertionError):
                    clients.verify_clients(archive, run, 'ipc', None, None, None, catalog_version=server)

    def test_legacy_call_signature(self):
        run = dict(new_client=False, new_core=False, order=['desktop_ipc'])
        with patch('production_clients.subprocess.run') as probe:
            probe.return_value.stdout = '{"state":"connected","error":null,"wire":[],"workspace":{}}'
            clients.verify_clients(dict(revision='old', modern=False), run, 'ipc', None, None, None)

    def test_candidate_v1_does_not_pass_as_production_v2(self):
        servers = []
        for core in (1, 2):
            rows = [{side: dict(catalog_version=min(client, core)) for side in (matrix.IPC, matrix.WEB)}
                    for client in (1, 2)]
            servers.append(dict(clients=rows))
        self.assertEqual(matrix.status(servers), 'passed')
        servers[1]['clients'][1][matrix.WEB]['catalog_version'] = 1
        self.assertEqual(matrix.status(servers), 'pending-production-v2')
        servers.pop()
        with self.assertRaises(AssertionError):
            matrix.status(servers)

    def test_event_drain_rejects_leak_and_missing_revision(self):
        def event(name, revision):
            data = dict(id=name, revision=revision, kind='sheet' if name == 'matrix-end' else 'surface',
                        session_key=matrix.SESSION)
            return dict(params=dict(topic='workbench.changed', data=data))

        valid = [event('catalog-1', str(r)) for r in range(1, 5)] + [event('matrix-end', '1')]
        self.assertEqual(len(matrix.drain_events(lambda *_: None, 1, valid.copy())), 5)
        for bad in [valid[1:], valid[:2] + valid[3:], valid[:3] + valid[4:], [event('catalog-2', '1'), *valid], [dict(valid[0], catalog_version=1), *valid]]:
            with self.assertRaises(AssertionError):
                matrix.drain_events(lambda *_: None, 1, bad)

    def test_catalog_denial_requires_specific_error(self):
        hidden = dict(code=-32009, message='session not found')
        invalid = dict(code=-32602, message='invalid workbench request')
        for method in ('workbench.create', 'workbench.get', 'workbench.receipt', 'workbench.apply'):
            for version, ceiling in ((1, 0), (1, 1), (2, 1), (2, 2)):
                expected = invalid if method == 'workbench.create' and version == ceiling == 1 else hidden
                for error in (hidden, invalid, dict(code=-32009, message='revision conflict'),
                              dict(code=-32000, message='session not found'),
                              dict(code=-32000, message='workbench storage unavailable'),
                              dict(code=-32001, message='rate limited')):
                    for exc in (matrix.Refused(error), RuntimeError(f'{method} failed: {error}')):
                        call = Mock(side_effect=exc)
                        if error == expected:
                            matrix.catalog_denied(call, method, {}, version, ceiling)
                        else:
                            with self.assertRaises(AssertionError):
                                matrix.catalog_denied(call, method, {}, version, ceiling)

    def test_gateway_shutdown_requires_closed_web_and_live_ipc(self):
        saved = {'document': 'same'}
        ipc, web = Mock(return_value=saved), Mock(return_value=saved)
        with patch.object(matrix, 'toggle', return_value=42) as toggle:
            def shutdown():
                return matrix.gateway_shutdown('server', 'home', 42, 8000, ipc, web, {}, saved)

            with self.assertRaises(AssertionError):
                shutdown()
            web.side_effect = [saved, ConnectionClosed(None, None)]
            self.assertEqual(shutdown()['server_id'], 42)
            toggle.assert_called_with('server', 'home', 42, 8000, ipc, False)
            web.side_effect = [saved, ConnectionClosed(None, None)]
            ipc.return_value = {}
            with self.assertRaises(AssertionError):
                shutdown()
            toggle.side_effect = AssertionError('still enabled')
            web.side_effect = None
            with self.assertRaisesRegex(AssertionError, 'still enabled'):
                shutdown()
