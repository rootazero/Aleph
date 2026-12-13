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
