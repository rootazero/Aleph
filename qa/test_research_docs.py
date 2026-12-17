"""Keep the discoverable mode catalog and study operations in the reference."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]


def reference(name):
    return (ROOT / 'docs/reference' / name).read_text(encoding='utf-8')


class ResearchDocs(unittest.TestCase):
    def test_research_entry_matches_catalog(self):
        catalog = (ROOT / 'src/config/types/policies/session_mode.rs').read_text(encoding='utf-8')
        aliases = set(re.findall(r'\bid: "([a-z]+)"', catalog))
        self.assertIn('research', aliases)
        modes = reference('MODE_SYSTEM.md')
        section = reference('FEATURE_LOCATOR.md').split('### 5.16 ', 1)[1].split('### ', 1)[0]
        for document in (section, modes):
            for name in aliases | {'auto'}:
                self.assertIn(f'`/{name}`', document)
            for method in ('research.list', 'research.get', 'research.update', 'research.changed'):
                self.assertIn(method, document)

    def test_research_verification_routes(self):
        routes = reference('SUBSYSTEM_ROUTING.md')
        self.assertIn('src/research', routes)
        for script in ('research_dual.py', 'research_experiment.py'):
            self.assertIn(script, routes)
            self.assertTrue((ROOT / 'qa' / script).is_file())
        search = reference('FEATURE_LOCATOR.md').split('### 3.18 ', 1)[1].split('### ', 1)[0]
        self.assertIn('research/egress.rs', search)
