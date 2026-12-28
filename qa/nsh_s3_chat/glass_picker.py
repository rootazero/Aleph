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


def frame_bounds(frames: list) -> dict:
    """Bound each first observation, allowing for capture time on both sides."""
    if not frames:
        raise ValueError('Missing picker frames')
    bounds = dict(pixel=None, threshold=None, readable=None)
    previous_start = previous_end = 0
    for start, end, count, readable in frames:
        if (any(type(t) not in (float, int) or not math.isfinite(t) for t in (start, end))
                or not previous_end <= start < end or type(count) is not int or count < 0
                or type(readable) is not bool):
            raise ValueError('Invalid picker capture interval or observation')
        for key, seen in (('pixel', count > 0), ('threshold', count >= 250), ('readable', readable)):
            if seen and bounds[key] is None:
                bounds[key] = [previous_start, end]
        previous_start, previous_end = start, end
    return bounds
