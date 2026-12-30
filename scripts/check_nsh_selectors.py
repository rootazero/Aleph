"""Audit each selector call site, including custom candidates and reviewed exclusions."""
import argparse
import json
import re
import sys
from collections import Counter
from pathlib import Path

PANEL = Path(__file__).resolve().parents[1] / 'interfaces/panel'
CANDIDATE = re.compile(
    r'<((?:[A-Z]\w*?)?(?:Picker|Suggestions|Commands|Select|Popover|Listbox|Float|Candidates|Choices|ComboBox|Dropdown|Menu|Overlay))\b'
    r"""\s*|\brole\s*=\s*(?:\{\s*)?["'](listbox|menu|combobox)["']""")

# Paths are relative to the Panel. Repeated calls are listed in source order.
GROUPS = {
    ('PanelSelect', 'selector'): {
        'modules/AgentManage': 'template', 'modules/AgentSettings': 'primary model,recovery mode',
        'modules/Agents': 'category,default agent', 'modules/GatewayLogs': 'level,line count',
        'modules/ScheduledJobEditor': 'agent', 'modules/TeamDirectory': 'template',
        'modules/Teams': 'evidence', 'modules/UsageMetrics': 'team,scope,time range',
        'modules/chat/RunActivity': 'evidence', 'shell/ChannelAgentBinding': 'agent',
        'shell/DiscordChannelSettings': 'server', 'shell/GatewayChannels': 'dynamic field',
        'shell/GatewayCredentials': 'pairing link', 'shell/GatewayGeneration': 'voice,output format',
        'shell/GatewaySecurityEditors': 'severity,action', 'shell/ModelPolicySettings': 'model',
    },
    ('PanelDatePicker', 'selector'): {'modules/ScheduledJobEditor': 'schedule',
                                      'shell/SessionArchive': 'start,end'},
    ('ComposerPopover', 'selector'): {
        'modules/Chat': 'voice', 'modules/chat/ChatSessionOptions': 'mode and permission',
        'modules/chat/ComposerProjects': 'project', 'modules/chat/ModelPicker': 'model',
        'modules/chat/ReasoningPicker': 'reasoning',
    },
    ('ComposerPopover', 'action'): {'modules/Chat': 'session operations'},
    ('PanelPopover', 'selector'): {'modules/chat/TeamRosterPopover': 'team members',
                                   'shell/GatewayProviders': 'protocol', 'shell/ThemePicker': 'appearance'},
    ('PanelPopover', 'shared'): {'modules/chat/ComposerPopover': 'composer wrapper'},
    ('PanelPopover', 'action'): {'shell/ChatSidebar': 'navigation'},
    ('Select', 'shared'): {'ui/Field': 'field'},
    ('DatePicker', 'shared'): {'ui/Field': 'calendar'},
    ('Popover', 'shared'): {'ui/Layout': 'anchor'},
    ('ModelPicker', 'selector'): {'modules/Chat': 'model'},
    ('ReasoningPicker', 'selector'): {'modules/Chat': 'reasoning'},
    ('TeamRosterPopover', 'selector'): {'modules/Chat': 'team members'},
    ('ThemePicker', 'selector'): {'shell/ChatSidebar': 'chat', 'shell/Sidebar': 'modules'},
    ('ProviderProtocolPicker', 'selector'): {'shell/GatewayProviders': 'protocol'},
    ('WorkspacePicker', 'inline'): {'modules/chat/Workbench': 'workspace views'},
    ('ProviderPresetPicker', 'inline'): {'shell/GatewayProviders': 'presets'},
    ('AgentSuggestions', 'inline'): {'modules/Chat': 'mentions', 'modules/chat/TeamConversation': 'team'},
    ('ChatCommands', 'inline'): {'modules/Chat': 'slash commands'},
    ('PanelFloat', 'inline'): {
        'modules/Chat': 'mentions', 'modules/Terminal': 'terminal', 'modules/chat/ChatCommands': 'slash',
        'modules/chat/ContextSheet': 'context', 'modules/chat/Questionnaire': 'questions',
        'modules/chat/TeamConversation': 'team',
    },
    ('PhoneOverlay', 'modal'): {'shell/Shell': 'phone'},
    ('PanelFloat', 'modal'): {'ui/Layout': 'dialog'},
}
MODALS = {'modules/CuratedMemory': 'memory', 'modules/MemoryWriteLedger': 'ledger',
          'shell/MoreDrawer': 'drawer', 'shell/PairingForm': 'pairing', 'shell/PhoneAlerts': 'alerts'}


def reviewed():
    sites = {}
    for (component, kind), paths in GROUPS.items():
        for path, names in paths.items():
            sites.setdefault((path + '.tsx', component), []).extend((kind, name) for name in names.split(','))
    for component in ('PanelFloat', 'Overlay'):
        for path, name in MODALS.items():
            sites[path + '.tsx', component] = [('modal', name)]
    return sites


def inventory(root: Path) -> list:
    known = reviewed()
    result = []
    for file in sorted(root.rglob('*.tsx')):
        path = file.relative_to(root)
        if set(path.parts) & {'.nsh', 'node_modules', 'fixtures'} or file.name.endswith(('.test.tsx', '.fixture.tsx')):
            continue
        source = file.read_text()
        aliases = {alias: name for imports in re.findall(r'import\s*\{([^}]*)\}\s*from\b', source)
                   for name, alias in re.findall(r'\b(\w+)\s+as\s+(\w+)', imports)
                   if CANDIDATE.fullmatch('<' + name)}
        pattern = CANDIDATE
        if aliases:
            pattern = re.compile(CANDIDATE.pattern + r'|<(' + '|'.join(map(re.escape, aliases)) + r')\b')
        for match in pattern.finditer(source):
            name = match[1] or match[2] or match[3]
            component = aliases.get(name, name)
            sites = known.get((path.as_posix(), component), [])
            kind, purpose = sites.pop(0) if sites else ('unknown', '')
            result.append(dict(path=path.as_posix(), line=source.count('\n', 0, match.start()) + 1,
                               component=component, kind=kind, purpose=purpose))
    for (path, component), entries in known.items():
        for _, purpose in entries:
            result.append(dict(path=path, line=0, component=component, kind='missing', purpose=purpose))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, default=PANEL)
    parser.add_argument('--json', action='store_true')
    args = parser.parse_args()
    rows = inventory(args.root)
    errors = [row for row in rows if row['kind'] in ('unknown', 'missing')]
    for row in errors:
        print('{path}:{line} {component} {kind} {purpose}'.format(**row), file=sys.stderr)
    print(json.dumps(rows, indent=2) if args.json else dict(Counter(r['component'] for r in rows)))
    return int(bool(errors))


if __name__ == '__main__':
    sys.exit(main())
