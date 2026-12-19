"""Measure first ink in the fixed 1180 x 800 light-theme rows fixture."""
import argparse
import json
from pathlib import Path
import re
import subprocess

import numpy as np


def first_ink(times, counts, start):
    hits = np.flatnonzero(counts >= 12)
    if not len(hits) or not hits[0] or times[hits[0]] < start:
        raise ValueError('Missing or already occupied ink region')
    i = hits[0]
    return {'ms': round(times[i] - start, 3), 'interval_ms': round(times[i] - times[i-1], 3)}


def key_ink(times, images, keys):
    # Count changed pixels, since a moving caret can cancel the ink of a narrow digit.
    changed = np.abs(np.diff(images.astype(np.int16), axis=0)) > 50
    advances = np.flatnonzero(changed.sum((1, 2)) >= 50) + 1
    result = []
    for i, start in enumerate(keys):
        stop = keys[i + 1] if i + 1 < len(keys) else start + 150
        hits = advances[(times[advances] >= start) & (times[advances] < stop)]
        if len(hits) != 1 or times[-1] < stop:
            raise ValueError('Expected one visible glyph advance per key')
        hit = hits[0]
        if not np.any(images[hit] < 140):
            raise ValueError('Missing composer text')
        result.append({'ms': round(times[hit] - start, 3),
                       'interval_ms': round(times[hit] - times[hit - 1], 3)})
    return result


def display_times(frames, limit=3000):
    times = []
    for frame in frames:
        if frame.get('video_ms', 0) >= limit:
            break
        if 'dropped' in frame:
            raise ValueError('Capture gap during latency measurement')
        if 'video_ms' in frame:
            times.append(frame['display_ms'])
    if len(times) < 2 or not np.all(np.isfinite(times)) or np.any(np.diff(times) <= 0):
        raise ValueError('Missing or unordered presentation timestamps')
    return np.asarray(times)


def paste_time(events, log):
    start = next(e['ms'] for e in events if e['event'] == 'input_start')
    sent = next(e['ms'] for e in events if e['event'] == 'sent')
    stamps = [float(value) for value in re.findall(r'^paste_ms=([\d.]+)$', log, re.M)]
    matches = [stamp for stamp in stamps if start <= stamp <= sent]
    if len(matches) != 1:
        raise ValueError('Expected exactly one paste within the sampled input window')
    return matches[0]


def latency(directory, log):
    events = [json.loads(row) for row in (directory / 'events.jsonl').read_text().splitlines()]
    window = events[0]['window']
    if (window['width'], window['height']) != (1180, 800):
        raise ValueError('Recalibrate the composer and reply crops for this window')
    paste = paste_time(events, log.read_text())
    delta = next(e['ms'] for e in events if e['event'] == 'provider_delta')
    frames = [json.loads(row) for row in (directory / 'frames.jsonl').read_text().splitlines()]
    keys = [float(value) for value in re.findall(r'^key_ms=([\d.]+)$', log.read_text(), re.M)]
    if any(e.get('action') == 'type' for e in events):
        if len(keys) != 20:
            raise ValueError('Expected all twenty key timestamps')
        times = display_times(frames, float('inf'))
        raw = subprocess.check_output(['ffmpeg', '-loglevel', 'error', '-i', directory / 'window.mov',
            '-vf', 'crop=400:32:220:700,format=gray', '-fps_mode', 'passthrough', '-f', 'rawvideo', '-'])
        images = np.frombuffer(raw, np.uint8).reshape(len(times), 32, 400)
        return {'keys': key_ink(times, images, keys)}
    times = display_times(frames)
    # The first M and the right half of the pasted prompt. Ignore the blinking cursor.
    raw = subprocess.check_output(['ffmpeg', '-loglevel', 'error', '-i', directory / 'window.mov',
        '-frames:v', str(len(times)), '-vf', 'crop=220:520:240:212,format=gray',
        '-fps_mode', 'passthrough', '-f', 'rawvideo', '-'])
    ink = np.frombuffer(raw, np.uint8).reshape(len(times), 520, 220) < 140
    return {'paste': first_ink(times, ink[:, 496:516, 105:180].sum((1, 2)), paste),
            'reply': first_ink(times, ink[:, 8:24, 2:17].sum((1, 2)), delta)}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('log', type=Path, help='stdout with ALEPH_QA_INPUT_TIMING=1')
    args = parser.parse_args()
    print(json.dumps(latency(args.directory, args.log)))
