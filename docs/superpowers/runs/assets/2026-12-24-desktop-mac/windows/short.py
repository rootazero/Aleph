"""Run from a Windows source archive with the repository QA probes on PYTHONPATH."""
import json
import sys
from pathlib import Path

from PIL import Image
import desktop_light as light
import desktop_light_windows as windows
from desktop_light_fixture import save


def bands(out, frames):
    rows = []
    for frame in frames:
        with Image.open(out / frame['file']) as image:
            for y in (34, 35, 36):
                row = image.convert('RGB').crop((370, y, 1060, y + 1))
                span = max(hi - lo for lo, hi in row.getextrema())
                base = row.getpixel((0, 0))
                diff = [x for x in range(370, 1060) if row.getpixel((x - 370, 0)) != base]
                rows.append([frame['file'], y, min(diff, default=None), max(diff, default=None), len(diff), span])
    return rows


def main(server, shell, out, theme):
    out.mkdir()
    light.HEIGHT = 560
    scene = dict(light.SCENE, window=[1200, 560])
    geometry = windows.capture(server.resolve(), shell.resolve(), out.resolve(), scene, theme)
    trace, layout = geometry['trace'], geometry['layout']
    save(out / 'geometry.json', geometry)
    frame = trace['frames'][trace['frame']]
    with Image.open(out / frame['file']) as shot:
        layout['composer'] = light.measured_composer(shot.convert('RGB'), geometry['scale'], layout['field'], layout['send'])
    save(out / 'geometry.json', geometry)
    window = trace['window']
    checks, *_ = light.check_layout(layout, window['right_inset'])
    checks.update({key: dict(passed=value) for key, value in geometry['scene_checks'].items()})
    checks['size'] = dict(passed=[window['width'], window['height']] == scene['window'])
    rows = bands(out, trace['frames'])
    save(out / 'bands.json', rows)
    for y in (34, 35):
        span = max(row[-1] for row in rows if row[1] == y)
        checks[str(y)] = dict(span=span, passed=span == 0)
    save(out / 'report.json', checks)
    print(json.dumps(checks, ensure_ascii=False))
    return int(not all(check['passed'] for check in checks.values()))


if __name__ == '__main__':
    sys.exit(main(*map(Path, sys.argv[1:4]), sys.argv[4]))
