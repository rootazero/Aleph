"""Match each operation to its own asserted result, independently of scenario exit status."""
OPERATIONS = ('first', 'cancel', 'reopen', 'concurrent', 'disconnect', 'revoke', 'other_session')
RESOURCE_CASES = {
    'files': 'export', 'canvas': 'legacy', 'research': 'legacy', 'browser': 'legacy',
    'design': 'design', 'tray': 'legacy', 'activity': 'legacy', 'approvals': 'legacy',
    'design_draft': 'design', 'sheet': 'sheet', 'document': 'report', 'trade': 'ledger',
    'catalog': 'catalog', 'dashboard': 'catalog',
}
CASE_OVERRIDES = {('trade', 'cancel'): 'trade', ('tray', 'other_session'): 'export'}
NOT_APPLICABLE = {
    ('canvas', 'other_session'): '普通画布按主体和 canvas_id 访问，会话关联另由 design_draft 验证。',
    ('browser', 'other_session'): '本地浏览器标签按 tab 和 generation 访问，不绑定会话。',
    ('browser', 'revoke'): '只有 Desktop IPC 能操作本机标签，配对设备没有可撤销的标签访问权。',
}
PANEL_OPERATIONS = {('canvas', 'cancel'), ('files', 'cancel'), ('approvals', 'other_session'),
                    ('design_draft', 'cancel')} | {('design', op) for op in OPERATIONS}


def sources(view, op):
    if (view, op) in PANEL_OPERATIONS:
        return ['panel']
    if view == 'research':
        return ['research']
    return ['runs/0', 'runs/1']


def reference(view, op, path):
    case = CASE_OVERRIDES.get((view, op), RESOURCE_CASES[view])
    return f'{case}/result.json#/{path}/observations/{view}/{op}'


def has_observation(view, op, item):
    actual = item.get('actual')
    if not item.get('assertion') or not actual:
        return False
    if (view, op) == ('design_draft', 'disconnect'):
        connections = actual.get('connections', [])
        return bool(actual.get('closed') and actual.get('subject') and actual.get('key')
                    and actual.get('revision') and len(connections) == 2 and all(connections)
                    and connections[0] != connections[1])
    return True


def complete_matrix(matrix):
    if set(matrix) != set(RESOURCE_CASES):
        return False
    for view, row in matrix.items():
        if set(row) != set(OPERATIONS):
            return False
        for op, cell in row.items():
            if (view, op) in NOT_APPLICABLE:
                if cell.get('status') != 'not_applicable' or not cell.get('reason'):
                    return False
                continue
            evidence = cell.get('evidence', [])
            paths = sources(view, op)
            if cell.get('status') != 'passed' or len(evidence) != len(paths):
                return False
            for item, path in zip(evidence, paths):
                if (item.get('source') != reference(view, op, path) or item.get('error')
                        or not has_observation(view, op, item)):
                    return False
    return True


def resource_matrix(cases):
    matrix = {}
    for view, default in RESOURCE_CASES.items():
        row = matrix[view] = {}
        for op in OPERATIONS:
            if reason := NOT_APPLICABLE.get((view, op)):
                row[op] = dict(status='not_applicable', reason=reason)
                continue
            case = CASE_OVERRIDES.get((view, op), default)
            result = cases.get(case, {})
            containers = {f'runs/{i}': run for i, run in enumerate(result.get('runs', []))}
            containers.update(panel=result.get('panel', {}), research=result.get('research', {}))
            paths = sources(view, op)
            evidence = []
            for path in paths:
                observation = containers.get(path, {}).get('observations', {}).get(view, {}).get(op, {})
                if has_observation(view, op, observation):
                    evidence.append(dict(observation, source=reference(view, op, path),
                                         kind='panel_fixture' if path == 'panel' else 'live_rpc'))
            cell = row[op] = dict(evidence=evidence)
            error = next((item['error'] for item in evidence if item.get('error')), None)
            if error:
                cell.update(status='failed', reason=error)
            elif len(evidence) == len(paths):
                cell.update(status='passed')
            else:
                reason = f"{case} 缺少该操作的实际断言或结果"
                if result.get('error'):
                    reason += f"，场景中断于 {result['error']}"
                if view == 'browser' and row['first'].get('status') == 'failed':
                    reason = '本机打开标签失败，无法对该标签继续执行操作。'
                cell.update(status='unverified', reason=reason)
    return matrix
