"""Capture or compare a full NSH window against the desktop A scene."""
import argparse
from dataclasses import dataclass
import hashlib
from importlib import import_module
import json
import math
import subprocess
import sys
from pathlib import Path, PurePosixPath, PureWindowsPath

import numpy as np
from PIL import Image, ImageChops

from motion_video import capture_gaps


HERE = Path(__file__).resolve().parent
ASSETS = HERE.parents[1] / 'docs/superpowers/specs/assets'
SCENE = json.loads((HERE / 'desktop_light_scene.json').read_text(encoding='utf-8'))
WIDTH, HEIGHT = SCENE['window']
NATIVE_PLATFORMS = {'macos': 'darwin', 'windows': 'win32', 'linux': 'linux'}


def number(value):
    return type(value) in (int, float) and math.isfinite(value)


def measure(actual, expected, *, scale=None):
    delta = round(actual - expected, 8)
    tolerance = SCENE['tolerance']
    if scale is None:
        passed = abs(delta) <= tolerance
    else:
        low, high = round((expected - tolerance) * scale), round((expected + tolerance) * scale)
        passed = low <= round(actual * scale) <= high
    return dict(actual=actual, expected=expected, delta=delta, passed=passed)


@dataclass(frozen=True)
class Rect:
    x: float
    y: float
    width: float
    height: float

    @property
    def right(self):
        return self.x + self.width

    @property
    def bottom(self):
        return self.y + self.height

    @property
    def center(self):
        return self.x + self.width / 2

    def overlaps(self, other):
        return (self.x < other.right and other.x < self.right and
                self.y < other.bottom and other.y < self.bottom)


def check_layout(layout, inset):
    def box(name):
        values = layout[name]
        if not isinstance(values, list) or len(values) != 4 or not all(map(number, values)):
            raise ValueError(f'Invalid bounds for {name}')
        r = Rect(*values)
        if not (0 <= r.x < r.right <= WIDTH and 0 <= r.y < r.bottom <= HEIGHT):
            raise ValueError(f'Empty or clipped {name}')
        return r

    rail, main, viewport = box('rail'), box('main'), box('viewport')
    body, composer = box('body'), box('composer')
    action, tools = box('last_action'), box('tools')
    notification, toggle = box('notification'), box('toggle')
    split = SCENE['rail_width']
    center = (WIDTH + split) / 2
    gap = tools.y - action.bottom
    buttons = (notification, toggle)
    checks = {
        'rail.width': measure(rail.width, split),
        'main.width': measure(main.width, WIDTH - split),
        'composer.height': measure(composer.height, SCENE['composer_height']),
        'composer.top': measure(composer.y, HEIGHT - SCENE['bottom_margin'] - SCENE['composer_height']),
        'composer.margin': measure(HEIGHT - composer.bottom, SCENE['bottom_margin']),
        'column.alignment': measure(body.center, composer.center),
        'last_visible_gap': measure(gap, SCENE['last_visible_gap']),
        'unclipped': dict(passed=(gap > 0 and tools.bottom <= composer.y and
                                  viewport.x <= action.x < action.right <= viewport.right and
                                  viewport.y <= action.y < action.bottom <= viewport.bottom and
                                  main.x <= tools.x < tools.right <= main.right and
                                  not any(b.overlaps(row) for b in buttons for row in (action, tools)))),
        'button_order': dict(passed=(main.x <= notification.x and
                                     0 <= toggle.x - notification.right <= toggle.width and
                                     0 <= WIDTH - inset - toggle.right <= toggle.width and
                                     all(b.y <= b.height for b in buttons) and
                                     max(notification.y, toggle.y) < min(notification.bottom, toggle.bottom))),
    }
    for name, rect in [('rail', rail), ('main', main), ('viewport', viewport)]:
        checks[name + '.left'] = measure(rect.x, 0 if name == 'rail' else split)
        checks[name + '.right'] = measure(rect.right, split if name == 'rail' else WIDTH)
        checks[name + '.top'] = measure(rect.y, 0)
        checks[name + '.bottom'] = measure(rect.bottom, HEIGHT)
    for name, rect in [('body', body), ('composer', composer)]:
        checks[name + '.center'] = measure(rect.center, center)
        checks[name + '.width'] = measure(rect.width, SCENE['column_width'])
        checks[name + '.left'] = measure(rect.x, center - SCENE['column_width'] / 2)
        checks[name + '.right'] = measure(rect.right, center + SCENE['column_width'] / 2)
    return checks, composer, action, tools


def check_trace(trace, digest):
    platform = trace['platform']
    window = trace['window']
    executable = trace['executable']
    windows = platform == 'windows'
    path = PureWindowsPath(executable) if windows else PurePosixPath(executable)
    if (trace['source'] != 'nsh' or platform not in NATIVE_PLATFORMS or
            not path.is_absolute() or path.name != ('aleph-nsh-shell.exe' if windows else 'aleph-nsh-shell') or
            not all(type(n) is int and n > 0 for n in (trace['shell_pid'], window['id'])) or
            [window['width'], window['height']] != SCENE['window'] or trace['sha256'] != digest):
        raise ValueError('Wrong native window, executable or image digest')
    times, frames, index = trace['timestamps_ms'], trace['frames'], trace['frame']
    if (not isinstance(times, list) or len(times) < 2 or not all(map(number, times)) or times[0] < 0 or
            any(a >= b for a, b in zip(times, times[1:])) or type(index) is not int or not 0 <= index < len(times) or
            not isinstance(frames, list) or len(frames) != len(times)):
        raise ValueError('Missing or inconsistent capture frames')
    previous = -1
    for row in frames:
        ms = row['video_ms']
        if type(row['frame']) is not int or not number(ms) or ms < 0 or ms <= previous:
            raise ValueError('Invalid capture frame or timestamp')
        previous = ms
    if capture_gaps(frames, times):
        raise ValueError('Dropped capture frames')
    if any('sha256' in row for row in frames) and frames[index].get('sha256') != digest:
        raise ValueError('Selected frame digest does not match screenshot')
    if 'caret' in trace:
        caret_frame = trace['caret']['frame']
        if type(caret_frame) is not int or caret_frame != index:
            raise ValueError('Caret frame does not match selected frame')
    return dict(passed=True, source=trace['source'], platform=platform, executable=executable,
                shell_pid=trace['shell_pid'], window=window, sha256=digest,
                frame=index, video_ms=times[index], frames=len(times))


def visible_controls(image, rect, scale, segments):
    bounds = tuple(round(v * scale) for v in (rect.x, rect.y, rect.right, rect.bottom))
    region = np.asarray(image.crop(bounds), dtype=np.int16)
    if min(region.shape[:2]) < 2:
        return dict(passed=False, error='Empty control row')
    vertical, horizontal = (np.abs(np.diff(region, axis=axis)).max(axis=2) >= 40 for axis in (0, 1))
    columns = np.flatnonzero(horizontal.any(axis=0))
    if not len(columns):
        return dict(passed=False, error='No visible controls')
    end_gap = max(int(columns[0]), horizontal.shape[1] - 1 - int(columns[-1])) / scale
    spans = []
    for axis, edges in enumerate((vertical, horizontal)):
        for tile in np.array_split(edges, segments, axis=1):
            spans.append(np.count_nonzero(tile.sum(axis=axis) >= 2))
    min_span = int(min(spans)) / scale
    return dict(passed=min_span >= 9 and end_gap <= rect.height, min_stroke_span=min_span, end_gap=end_gap)


def outer_edge(image, scale, box, axis, first):
    bounds = tuple(round(v * scale) for v in box)
    strip = np.asarray(image.crop(bounds), dtype=np.int16)
    gradients = np.abs(np.diff(strip, axis=axis)).max(axis=2)
    profile = np.median(gradients, axis=1 - axis)
    # Resampling can leave a weaker echo outside the rounded border.
    edges = np.flatnonzero(profile >= max(8, 0.4 * profile.max(initial=0)))
    if len(edges):
        return bounds[1 - axis] + int(edges[0] if first else edges[-1]) + 1
    return None


def measured_composer(image, scale, field, send):
    # The NSH text field exposes its editable area, not the outer border.
    x, y, width, height = field
    cy = y + height / 2
    right = send[0] + send[2]
    start, end = x + width / 4, x + 3 * width / 4
    top = outer_edge(image, scale, (start, y - 26, end, y), 0, True)
    bottom = outer_edge(image, scale, (start, y + height, end, y + height + 26), 0, False)
    left = outer_edge(image, scale, (x - 40, cy - 4, x, cy + 4), 1, True)
    right = outer_edge(image, scale, (right, cy - 4, right + 30, cy + 4), 1, False)
    if None not in (left, top, right, bottom):
        return [v / scale for v in (left, top, right - left, bottom - top)]
    return None


def composer_pixels(image, scale, target):
    pixels = {}
    middle = target.y + target.height / 2
    for name, pos, axis in [('top', target.y, 0), ('bottom', target.bottom, 0),
                            ('left', target.x, 1), ('right', target.right, 1)]:
        box = ((pos - 8, middle - 4, pos + 8, middle + 4) if axis else
               (525, pos - 8, 920, pos + 8))
        edge = outer_edge(image, scale, box, axis, name in ('top', 'left'))
        if edge is not None:
            pixels[name] = edge
    if 'left' in pixels and 'right' in pixels:
        pixels['width'] = pixels['right'] - pixels['left']
    if 'top' in pixels and 'bottom' in pixels:
        pixels['height'] = pixels['bottom'] - pixels['top']
    return pixels


def composer_checks(pixels, scale, rect, prefix):
    expected = dict(top=rect.y, bottom=rect.bottom, left=rect.x, right=rect.right,
                    width=rect.width, height=rect.height)
    checks = {name: (measure(pixels[name] / scale, value, scale=scale) if name in pixels
                     else dict(passed=False, error='Missing composer edge'))
              for name, value in expected.items()}

    def whole_point_shift(edge):
        shift = round(pixels[edge] / scale - expected[edge])
        if round((expected[edge] + shift) * scale) == pixels[edge]:
            return shift
        return None

    for size, start, end in [('width', 'left', 'right'), ('height', 'top', 'bottom')]:
        if size not in pixels:
            continue
        first, last = whole_point_shift(start), whole_point_shift(end)
        if first is not None and last is not None:
            checks[size]['passed'] = abs(last - first) <= SCENE['tolerance']
    return {prefix + name: check for name, check in checks.items()}


def image_checks(image, scale, theme):
    left = round(180 * scale)
    strip = image.crop((left, 0, round(320 * scale), image.height))
    gradients = np.abs(np.diff(np.asarray(strip, dtype=np.int16), axis=1)).max(axis=2)
    band = round(5 * scale)
    checks = {}
    for name, rows in [('divider', gradients), ('top', gradients[:band]), ('bottom', gradients[-band:])]:
        profile = np.median(rows, axis=0)
        edge = int(profile.argmax())
        checks['image.' + name] = (measure((left + edge + 1) / scale, SCENE['rail_width'], scale=scale)
                                   if profile[edge] >= 4 else dict(passed=False, error='No divider'))
    # Between the reference's left icon and the West Lake prompt, text
    # from the transcript must not show through the window controls.
    safe = image.crop(tuple(round(v * scale) for v in (400, 3, 600, 36)))
    contrast = int(np.abs(np.diff(np.asarray(safe.convert('RGB'), dtype=np.int16), axis=1)).max())
    checks['image.control_clearance'] = dict(actual=contrast, maximum=8, passed=contrast <= 8)
    margin = image.crop(tuple(round(v * scale) for v in (1130, 100, 1170, 660)))
    observed = 'light' if np.median(np.asarray(margin)) > 127 else 'dark'
    checks['image.theme'] = dict(actual=observed, expected=theme, passed=observed == theme)
    return checks


def compare_scene(reference: Path, actual: Path, geometry: dict) -> dict:
    checks = {}
    report = dict(mode='compare-only', native_passed=False, passed=False, checks=checks)
    try:
        if not isinstance(geometry, dict):
            raise ValueError('Expected a geometry object')
        out = Path(geometry.get('out', actual.parent))
        theme = geometry['theme']
        expected = ASSETS / SCENE['references'][theme]
        if reference.read_bytes() != expected.read_bytes():
            raise ValueError('Reference does not match the selected theme')
        with Image.open(reference) as ref, Image.open(actual) as shot:
            scale = geometry['scale']
            crop = geometry['crop']
            if (not number(scale) or scale <= 0 or round(5 * scale) < 1 or
                    shot.size != (round(WIDTH * scale), round(HEIGHT * scale)) or
                    crop != [0, 0, *shot.size] or not all(type(v) is int for v in crop) or
                    ref.size != tuple(v * SCENE['reference_scale'] for v in SCENE['window'])):
                raise ValueError('Expected a full window at the declared scale')
            image = shot.convert('RGB')
            checks.update(image_checks(image, scale, theme))
            target = Rect((WIDTH + SCENE['rail_width'] - SCENE['column_width']) / 2,
                          HEIGHT - SCENE['bottom_margin'] - SCENE['composer_height'],
                          SCENE['column_width'], SCENE['composer_height'])
            pixels = composer_pixels(image, scale, target)
            checks.update(composer_checks(pixels, scale, target, 'image.composer.'))
            aligned = image.resize(ref.size, Image.Resampling.LANCZOS)
            out.mkdir(parents=True, exist_ok=True)
            Image.blend(ref, aligned, 0.5).save(out / 'overlay.png')
            ImageChops.difference(ref, aligned).save(out / 'diff.png')
            report.update(theme=theme, scale=scale, crop=crop, overlay=str(out / 'overlay.png'), diff=str(out / 'diff.png'))
        trace = geometry['trace']
        checks['trace'] = check_trace(trace, hashlib.sha256(actual.read_bytes()).hexdigest())
        scene_checks = geometry.get('scene_checks', {})
        if not isinstance(scene_checks, dict):
            raise ValueError('Expected a scene_checks object')
        if ('caret' in trace and 'caret_hidden' in scene_checks and
                trace['caret']['hidden'] is not scene_checks['caret_hidden']):
            raise ValueError('Caret visibility does not match scene_checks')
        checks.update({'scene.' + key: dict(passed=value is True) for key, value in scene_checks.items()})
        inset = trace['window'].get('right_inset', 0 if trace['platform'] == 'macos' else None)
        if not number(inset) or not 0 <= inset < WIDTH:
            raise ValueError('Invalid native right inset')
        layout_checks, composer, action, tools = check_layout(geometry['layout'], inset)
        checks.update(layout_checks)
        checks.update(composer_checks(pixels, scale, composer, 'image.layout.composer.'))
        checks['image.last_action'] = visible_controls(image, action, scale, 2)
        checks['image.tools'] = visible_controls(image, tools, scale, 7)
    except KeyError as error:
        report['error'] = f'Missing or unknown field: {error}'
        return report
    except (TypeError, ValueError, OSError, OverflowError) as error:
        report['error'] = str(error)
        return report
    report['passed'] = all(item['passed'] for item in checks.values())
    return report


def compare_capture(args):
    if sys.platform != NATIVE_PLATFORMS[args.platform]:
        raise ValueError(f'Cannot capture {args.platform} on {sys.platform}')
    adapter = import_module(f'desktop_light_{args.platform}')
    geometry = adapter.capture(args.server.resolve(), args.shell.resolve(), args.out.resolve(), SCENE, args.theme)
    if geometry['trace']['platform'] != args.platform:
        raise ValueError('Capture trace does not match the requested platform')
    actual = args.out / geometry['trace']['frames'][geometry['trace']['frame']]['file']
    with Image.open(actual) as shot:
        geometry['crop'] = [0, 0, *shot.size]
        layout = geometry['layout']
        if 'field' in layout and 'send' in layout:
            composer = measured_composer(shot.convert('RGB'), geometry['scale'], layout['field'], layout['send'])
            if composer:
                layout['composer'] = composer
    missing = sorted({'rail', 'main', 'viewport', 'body', 'last_action', 'tools', 'notification', 'toggle',
                      'composer'} - layout.keys())
    (args.out / 'geometry.json').write_text(json.dumps(geometry, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    result = compare_scene(ASSETS / SCENE['references'][args.theme], actual, geometry)
    result.update(mode='capture', native_passed=result['passed'], actual=str(actual), missing=missing,
                  scope='steady-state geometry',
                  unverified=['map artwork (route text only)', 'font rasterization and visual details',
                              'scroll offset', 'dynamic interactions', 'release build provenance'])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--compare-only', action='store_true')
    mode.add_argument('--platform', choices=NATIVE_PLATFORMS)
    parser.add_argument('--actual', type=Path)
    parser.add_argument('--reference', type=Path)
    parser.add_argument('--geometry', type=Path)
    parser.add_argument('--server', type=Path)
    parser.add_argument('--shell', type=Path)
    parser.add_argument('--theme', choices=SCENE['references'])
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    if args.compare_only:
        if not args.actual or not args.geometry or args.server or args.shell or args.theme:
            parser.error('--compare-only requires --actual and --geometry, with optional --reference')
        try:
            geometry = json.loads(args.geometry.read_text(encoding='utf-8'))
            geometry['out'] = str(args.out)
            reference = args.reference or ASSETS / SCENE['references'][geometry['theme']]
            result = compare_scene(reference, args.actual, geometry)
        except (KeyError, TypeError, ValueError, OSError) as error:
            result = dict(mode='compare-only', native_passed=False, passed=False, error=f'Invalid geometry: {error}')
    else:
        if not args.server or not args.shell or args.actual or args.reference or args.geometry:
            parser.error('--platform requires --server and --shell, with optional --theme')
        if args.out.exists() and (not args.out.is_dir() or any(args.out.iterdir())):
            parser.error('Native capture requires an empty output directory')
        args.out.mkdir(parents=True, exist_ok=True)
        args.theme = args.theme or 'light'
        try:
            result = compare_capture(args)
        except (ImportError, KeyError, TypeError, ValueError, OSError, RuntimeError, subprocess.SubprocessError) as error:
            result = dict(mode='capture', native_passed=False, passed=False, error=str(error))
    args.out.mkdir(parents=True, exist_ok=True)
    text = json.dumps(result, ensure_ascii=False, indent=2)
    (args.out / 'report.json').write_text(text + '\n', encoding='utf-8')
    print(text)
    return 0 if result['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
