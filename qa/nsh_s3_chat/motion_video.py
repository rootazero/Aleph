"""Measure vertical motion of a fixed-width transcript crop in an existing recording."""
import argparse
import json
import subprocess
from pathlib import Path

import numpy as np


def track(a, b, limit=120):
    # Compare the same interior rows, independent of the moving bottom edge.
    n = min(limit, len(a) // 5)
    windows = np.lib.stride_tricks.sliding_window_view(a, len(a) - 2*n, axis=0)
    match = b[n:-n].T
    if np.std(match) < 1:
        return None
    errors = np.mean(np.abs(windows - match), axis=tuple(range(1, windows.ndim)))
    i = int(errors.argmin())
    if errors[i] > np.std(match) * 0.45 or abs(i - n) == n:
        return None
    # Repeated line patterns can have several equally good offsets.
    if np.count_nonzero(errors <= errors[i] * 1.01) > 1:
        return None
    return i - n


def capture_gaps(log, timestamps):
    gaps = set()
    index = 0
    for row in log:
        if 'dropped' in row:
            gaps.add(index)
        elif 'frame' in row:
            if index >= len(timestamps) or row['frame'] != index or abs(timestamps[index] - row['video_ms']) > 2:
                raise ValueError('capture log does not match movie')
            index += 1
    if index != len(timestamps):
        raise ValueError('missing capture frames')
    return gaps


def analyze(video, crop):
    w, h, x, y = crop
    timestamps = subprocess.check_output(['ffprobe', '-v', 'error', '-select_streams', 'v:0',
        '-show_entries', 'frame=best_effort_timestamp_time', '-of', 'json', video])
    frames = json.loads(timestamps)['frames']
    log = Path(video).with_name('frames.jsonl')
    if not log.exists() and Path(video).name == 'window.mov':
        raise ValueError('Missing native capture log frames.jsonl')
    gaps = capture_gaps(map(json.loads, log.read_text().splitlines()),
                        [float(f['best_effort_timestamp_time']) * 1000 for f in frames]) if log.exists() else set()
    cmd = ['ffmpeg', '-loglevel', 'error', '-i', video, '-vf', f'crop={w}:{h}:{x}:{y},format=gray',
           '-fps_mode', 'passthrough', '-f', 'rawvideo', '-']
    last = None
    with subprocess.Popen(cmd, stdout=subprocess.PIPE) as proc:
        for index, frame in enumerate(frames):
            pixels = np.frombuffer(proc.stdout.read(w*h), np.uint8).reshape(h, w)
            # Narrow crops preserve the individual strokes of numbered motion rows.
            if w <= 32:
                gray = pixels.astype(np.float32)
                profile = (gray[:-2] + 2 * gray[1:-1] + gray[2:]) / 4
            else:
                profile = pixels.mean(axis=1)
            yield {'ms': float(frame['best_effort_timestamp_time']) * 1000,
                   'dropped': index in gaps,
                   'dy': None if last is None or index in gaps else track(last, profile),
                   'contrast': float(pixels[-60:].std())}
            last = profile
        if proc.wait():
            raise RuntimeError('video decode failed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('video', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--crop', nargs=4, type=int, required=True, metavar=('W', 'H', 'X', 'Y'))
    args = parser.parse_args()
    samples = list(analyze(args.video, args.crop))
    args.output.write_text(json.dumps(samples))
    pos = [s['dy'] for s in samples if s['dy'] and s['dy'] > 0]
    print(json.dumps({'frames': len(samples), 'unknown': sum(s['dy'] is None for s in samples),
                      'up': len(pos), 'down': sum((s['dy'] or 0) < 0 for s in samples),
                      'up_px_p50_p95_max': np.percentile(pos, [50, 95, 100]).tolist() if pos else []}))
