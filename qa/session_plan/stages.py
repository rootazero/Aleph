"""Analyze nested intervals from an isolated, instrumented Gateway."""


def exclusive_ns(parent, children):
    start, end = parent
    if end < start:
        raise ValueError('Negative parent duration')
    total, cursor = 0, start
    for left, right in sorted(children):
        if not start <= left <= right <= end:
            raise ValueError('Invalid child interval')
        total += max(0, left - cursor)
        cursor = max(cursor, right)
    return total + end - cursor


# Only subtract known synchronous calls. Concurrent bus tasks remain independent.
CHILDREN = {
    'commit': 'session_wait path_wait write_hold',
    'write_hold': 'disk_read decode_old resolve format decode_new progress dto replace bind owners record',
    'replace': 'backup live_write',
    'format': 'encode_numbers',
    'decode_old': 'decode', 'decode_new': 'decode', 'decode': 'markdown decode_numbers',
    'record': 'publish', 'publish': 'preview event_value event_json event_typed event_send',
    'history': 'activity page read_committed recovery messages history_json',
    'read_committed': 'session_wait path_wait read_hold',
    'read_hold': 'disk_read decode dto',
    'admit': 'event_parse', 'budget': 'spill offload', 'spill': 'offload',
    'offload': 'persist index',
}


def decode_spans(lines, meta):
    rows = []
    for line in lines:
        stage, *fields = line.split()
        start, end, calls, allocated, size = map(int, fields)
        if min(start, end - start, calls, allocated, size) < 0:
            raise ValueError('Invalid counters')
        rows.append(dict(meta, start=start, end=end, stage=stage, wall_ns=end-start,
                         alloc_count=calls, alloc_bytes=allocated, bytes=size, count=1, parent=None))
    children = [[] for _ in rows]
    for row in rows:
        valid = [name for name, stages in CHILDREN.items() if row['stage'] in stages.split()]
        if not valid:
            continue
        parents = [i for i, parent in enumerate(rows) if parent['stage'] in valid
                   and parent['start'] <= row['start'] <= row['end'] <= parent['end']]
        if row['stage'] == 'offload' and any(rows[i]['stage'] == 'spill' for i in parents):
            parents = [i for i in parents if rows[i]['stage'] == 'spill']
        if len(parents) != 1:
            # Generic event and storage helpers also run outside checklist requests.
            if row['stage'] in ('decode', 'disk_read', 'dto', 'session_wait', 'path_wait', 'publish',
                                'spill', 'offload', 'event_parse', *CHILDREN['publish'].split()):
                row['unlinked'] = 'ambiguous' if parents else 'outside'
                continue
            raise ValueError(f'Unmatched span {row}')
        index, = parents
        row['parent'] = rows[index]['stage']
        children[index].append((row['start'], row['end']))
    for row, nested in zip(rows, children):
        row['self_ns'] = exclusive_ns((row['start'], row['end']), nested)
    return rows
