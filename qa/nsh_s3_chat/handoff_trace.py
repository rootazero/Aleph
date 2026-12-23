"""Validate the test-only Core JSONL stream before publishing durations."""


class InvalidMeasurement(ValueError):
    """Only fixed, local reasons are safe to copy into evidence."""


def require(ok, reason):
    if not ok:
        raise InvalidMeasurement(reason)


def validate_event(record, pid, kind, identity, value, end):
    require(record.get('v') == 1 and record.get('pid') == pid and record.get('kind') == kind
            and value and record.get(identity) == value, 'unmatched Core event')
    require(all(type(record.get(k)) is int and record[k] >= 0
                for k in ('received_ns', end, 'projection_ns', 'storage_ns')), 'invalid Core timing')
    duration = record[end] - record['received_ns']
    require(duration > 0 and max(record['projection_ns'], record['storage_ns']) <= duration,
            'impossible Core interval')


def validate_ready(record, pid, run_id, expected):
    validate_event(record, pid, 'ready', 'run_id', run_id, 'ready_ns')
    require(len(set(row['id'] for row in expected)) == len(expected)
            and record.get('rows') == expected, 'different Core work')


def measure_core(events, pid, request_id, run_id, expected):
    require(len(events) == 2, 'missing or extra Core trace events')
    switch, ready = events
    validate_event(switch, pid, 'switched', 'request_id', request_id, 'committed_ns')
    require(expected, 'missing switch history')
    validate_ready(ready, pid, run_id, expected)
    gap = ready['received_ns'] - switch['committed_ns']
    require(gap >= 0, 'out-of-order Core events')
    elapsed = ready['ready_ns'] - switch['received_ns']
    return dict(elapsed_ns=elapsed, core_ns=elapsed - gap, gap_ns=gap,
                switch_ns=switch['committed_ns'] - switch['received_ns'],
                prepare_ns=ready['ready_ns'] - ready['received_ns'],
                projection_ns=switch['projection_ns'] + ready['projection_ns'],
                storage_ns=switch['storage_ns'] + ready['storage_ns'])
