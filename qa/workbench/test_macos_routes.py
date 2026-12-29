from pathlib import Path
import unittest
from unittest.mock import Mock, patch

import adaptive
import macos_routes as routes
from test_adaptive import temporary


class RouteTests(unittest.TestCase):
    def test_web_rejects_missing_duplicate_and_extra_routes(self):
        names = list(routes.WEB)
        self.assertEqual(len(names), 12)
        routes.check_picker(names, routes.WEB)
        for bad in (names[:-1], names[:-1] + ['Files'], names + ['Browser'], names + ['Design preview']):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                routes.check_picker(bad, routes.WEB)

    def test_title_must_be_unique_correct_and_picker_closed(self):
        routes.check_title(['Canvas library'], 'Canvas library', False)
        for titles, search in [([], False), (['Canvas'], False), (['Canvas library'] * 2, False),
                               (['Canvas library'], True)]:
            with self.subTest(titles=titles, search=search), self.assertRaises(RuntimeError):
                routes.check_title(titles, 'Canvas library', search)

    def test_native_picker_uses_view_bounds_and_excludes_title(self):
        def row(role, name, x, y, width=90, height=20):
            return dict(role=role, name=name, bounds=[x, y, width, height], id='')

        rows = [row('AXGroup', '工作区视图', 300, 70, 200, 500), row('Edit', '搜索工作区', 310, 80),
                row('Button', '研究', 310, 10), row('Button', '文件', 50, 120), row('Button', '取消', 310, 510)]
        rows.extend(row('Button', name, 310, 110 + i * 25) for i, name in enumerate(routes.NATIVE))
        self.assertEqual(len(routes.NATIVE), 14)
        self.assertEqual(routes.native_picker(rows)['文件'], [310, 110, 90, 20])
        for bad in (rows[1:], rows[:1] + rows[2:], rows[:-1], rows + [rows[-1]]):
            with self.assertRaises(RuntimeError):
                routes.native_picker(bad)

    def test_native_failure_restores_formal_observer_and_rejects_bad_shutdown(self):
        load, drags = adaptive.LOAD, adaptive.MacPanel.drags
        with temporary() as folder, patch.object(adaptive, 'resolve', return_value='rev'), \
                patch.object(adaptive, 'archive', return_value=Path(folder)), \
                patch.object(adaptive, 'mac_build', return_value={}), \
                patch.object(adaptive.mac, 'probe', return_value=lambda _: {}), \
                patch.object(adaptive, 'session') as session:
            root = Path(folder)
            (root / 'archive.commit').write_text('rev')
            for failure, message in [(RuntimeError('lost focus'), 'lost focus'),
                                     (routes.RoutesComplete(Mock(returncode=1)), 'Gateway')]:
                session.side_effect = failure
                with self.assertRaisesRegex(RuntimeError, message):
                    routes.native(root, root, dict(conditions={}, errors=[]))
                self.assertIs(adaptive.LOAD, load)
                self.assertIs(adaptive.MacPanel.drags, drags)
                self.assertFalse((root / 'run.json').exists())
