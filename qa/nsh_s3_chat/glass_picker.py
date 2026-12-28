"""Validate independent model picker diagnostics outside formal response timing."""
import math


def stable_target(first: list, second: list) -> list:
    for box in (first, second):
        if (not isinstance(box, list) or len(box) != 4 or any(type(n) is not int for n in box)
                or min(box[:2]) < 0 or min(box[2:]) <= 0):
            raise ValueError(f'Invalid picker target: {box!r}')
    if first != second:
        raise ValueError(f'Picker target moved: {first} -> {second}')
    return first


def frame_bounds(frames: list, *, changes: list | None = None) -> dict:
    """Use raw RGB changes when available, keeping the existing contrast test separate."""
    if not frames or (changes is not None and len(changes) != len(frames)):
        raise ValueError('Missing picker frames or raw observations')
    bounds = dict(pixel=None, threshold=None, readable=None)
    previous_start = previous_end = 0
    for i, (start, end, count, readable) in enumerate(frames):
        if (any(type(t) not in (float, int) or not math.isfinite(t) for t in (start, end))
                or not previous_end <= start < end or type(count) is not int or count < 0
                or type(readable) is not bool):
            raise ValueError('Invalid picker capture interval or observation')
        changed = count > 0 if changes is None else changes[i]
        if type(changed) is not bool or (not changed and (count or readable)):
            raise ValueError('Inconsistent raw pixel evidence')
        for key, seen in (('pixel', changed), ('threshold', count >= 250), ('readable', readable)):
            if seen and bounds[key] is None:
                bounds[key] = [previous_start, end]
        previous_start, previous_end = start, end
    return bounds


def validate_selection(selected: bool, still_open: bool, picks: int) -> None:
    """Accept a confirmed model change or a verified miss on the still-open list."""
    if (type(selected) is not bool or type(still_open) is not bool or type(picks) is not int
            or selected == still_open or picks != int(selected)):
        raise ValueError('Picker action and selected model disagree')


def validate_trace(events: list, opens: int) -> None:
    """Correlate local generations without comparing clocks across processes."""
    if type(opens) is not int or opens < 1:
        raise ValueError('Missing expected open count')
    active = count = latest = 0
    previous = 0
    pending = set()
    selectable = False
    for i, event in enumerate(events):
        if not isinstance(event, dict) or not {'open', 'request', 'stage', 'ms'} <= event.keys():
            raise ValueError('Incomplete picker event')
        op, req, stage, ms = (event[k] for k in ('open', 'request', 'stage', 'ms'))
        if i and (ms is None) != (events[0]['ms'] is None):
            raise ValueError('Inconsistent application clock')
        if type(op) is not int or op <= 0 or type(req) is not int or req < 0:
            raise ValueError('Invalid operation or request number')
        if ms is not None:
            if type(ms) not in (int, float) or not math.isfinite(ms) or ms < previous:
                raise ValueError('Invalid application clock')
            previous = ms
        key = op, req
        if stage == 'open' and not active and op == count + 1 and req == 0:
            count = active = op
            latest = 0
            selectable = False
        elif stage == 'request' and op == active and req == latest + 1:
            latest = req
            selectable = False
            pending.add(key)
        elif stage in ('success', 'failure', 'discard') and key in pending:
            if stage != 'discard' and key != (active, latest):
                raise ValueError('Stale picker response applied')
            pending.remove(key)
            if stage == 'success':
                selectable = True
        elif stage == 'pick' and op == active and req == 0 and selectable:
            selectable = False
        elif stage == 'close' and op == active and req == 0:
            active = 0
        elif stage in ('layout', 'mount', 'animation') and op == active and req in (0, latest):
            continue
        else:
            raise ValueError(f'Unexpected picker event: {stage} {key}')
    if pending:
        raise ValueError('Missing picker response or discard')
    if count != opens:
        raise ValueError(f'Expected {opens} opens, got {count}')
