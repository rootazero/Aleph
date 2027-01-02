import json
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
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

    def apps_servers(self, after_server='server'):
        servers = []
        for core in (False, True):
            results = []
            for client in (False, True):
                granted = core and client
                deps = ['live_events', 'workspace_v1', *clients.CATALOG]
                result = dict(revision='client' if client else 'old')
                for side in (matrix.IPC, matrix.WEB):
                    result[side] = dict(catalog_version=2, offered=clients.CATALOG, granted=clients.CATALOG,
                                        apps_offer=deps + ['workspace_apps_v1'] * client,
                                        apps_grant=deps + ['workspace_apps_v1'] * granted,
                                        workspace_apps_v1=granted)
                results.append(result)
            servers.append(dict(revision=after_server if core else 'old', clients=results))
        return servers

    def apps_status(self, servers):
        return matrix.status(servers, apps=True, before='old', after='client', after_server='server')

    def test_apps_status_requires_expected_archive_revisions(self):
        with self.assertRaises(AssertionError):
            matrix.status(self.apps_servers(), apps=True)
        shared = self.apps_servers(after_server='client')
        self.assertEqual(matrix.status(shared, apps=True, before='old', after='client'), 'passed')
        with self.assertRaises(AssertionError):
            self.apps_status(shared)
        for after, server in [('old', 'server'), ('client', 'old'), ('', 'server'), ('client', '')]:
            servers = self.apps_servers(after_server=server)
            for row in servers:
                row['clients'][1]['revision'] = after
            with self.assertRaises(AssertionError):
                matrix.status(servers, apps=True, before='old', after=after, after_server=server)

    def test_apps_status_rejects_missing_duplicate_or_swapped_archive_labels(self):
        for index in (None, 0, 1):
            new = 'server' if index is None else 'client'
            for labels in [(None, None), ('old', 'old'), (new, 'old'), ('old', 'unrelated')]:
                with self.subTest(core=index, labels=labels):
                    servers = self.apps_servers()
                    rows = servers if index is None else servers[index]['clients']
                    for row, label in zip(rows, labels):
                        if label is None:
                            del row['revision']
                        else:
                            row['revision'] = label
                    with self.assertRaises(AssertionError):
                        self.apps_status(servers)

    def test_apps_requires_each_observation_on_both_channels(self):
        self.assertEqual(self.apps_status(self.apps_servers()), 'passed')
        for side in (matrix.IPC, matrix.WEB):
            for core in (0, 1):
                for client in (0, 1):
                    for field in ('apps_offer', 'apps_grant', 'workspace_apps_v1'):
                        servers = self.apps_servers()
                        row = servers[core]['clients'][client][side]
                        value = row.pop(field)
                        with self.assertRaises(AssertionError):
                            self.apps_status(servers)
                        row[field] = not value if type(value) is bool else value + ['workspace_apps_v1']
                        with self.assertRaises(AssertionError):
                            self.apps_status(servers)
            for change in [dict(workspace_apps_v1=1), dict(catalog_version=1), dict(pending='v1'),
                           dict(apps_grant=['workspace_apps_v1', *clients.CATALOG]),
                           dict(apps_offer=['workspace_apps_v1', 'workspace_v1', 'live_events']),
                           dict(granted=clients.CATALOG[:1])]:
                servers = self.apps_servers()
                servers[1]['clients'][1][side].update(change)
                with self.assertRaises(AssertionError):
                    self.apps_status(servers)

    def test_apps_production_probe_rejects_new_client_grant_on_old_core(self):
        run = dict(new_client=True, new_core=True, catalog_client=True, order=[matrix.IPC])
        row = self.apps_servers()[0]['clients'][1][matrix.IPC]
        row.update(state='connected', error=None, negotiated=True, native=True, tray=True,
                   wire=clients.expected_views(run))
        row['workspace'] = dict.fromkeys(row['wire'], 'enabled')
        archive = dict(revision='test', modern=True, catalog_version=2, apps=True)
        with patch('production_clients.subprocess.run') as probe:
            probe.return_value.stdout = json.dumps(row)
            clients.verify_clients(archive, run, 'ipc', None, None, None, catalog_version=2, apps=False)
            with self.assertRaises(AssertionError):
                clients.verify_clients(archive, run, 'ipc', None, None, None, catalog_version=2)
            row['apps_grant'].append('workspace_apps_v1')
            probe.return_value.stdout = json.dumps(row)
            with self.assertRaises(AssertionError):
                clients.verify_clients(archive, run, 'ipc', None, None, None, catalog_version=2, apps=False)

    def test_apps_matrix_builds_two_v2_clients_and_separate_server(self):
        fixtures = iter(self.apps_servers())

        def exercise(server, clients, version, out, result, *, apps):
            self.assertEqual(version, 2)
            self.assertIs(apps, result['revision'] == 'server')
            result['clients'] = next(fixtures)['clients']

        root = adaptive.ROOT / 'target/qa/m5'
        root.mkdir(parents=True, exist_ok=True)
        with TemporaryDirectory(dir=root) as out, patch.object(sys, 'platform', 'darwin'), \
                patch.object(matrix, 'build_client') as build, patch.object(matrix, 'exercise', exercise), \
                patch.object(adaptive, 'archive', return_value=Path(out)), patch.object(matrix.subprocess, 'run'):
            self.assertEqual(matrix.run_matrix('old', 'client', Path(out), apps=True, after_server='server'), 0)
            self.assertEqual([(call.args[1], call.kwargs) for call in build.call_args_list], [
                ('old', dict(catalog_version=2, apps=False)), ('client', dict(catalog_version=2, apps=True))])
            report = json.loads((Path(out) / 'matrix.json').read_text())
            self.assertEqual([server['revision'] for server in report['servers']], ['old', 'server'])
            self.assertEqual(report['status'], 'passed')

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
