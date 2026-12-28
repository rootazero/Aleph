"""Drive the standalone NSH gallery and compare paired bare/lens captures."""

import argparse
import json
from pathlib import Path

import numpy as np
from PIL import Image


def profile_bounds(rect: dict, width: float, shape: tuple) -> tuple[slice, slice]:
    """Reject clipped captures before NumPy can silently shorten the sample."""
    height, pixels = shape[:2]
    left, top, span, depth = (rect.get(key) for key in ('x', 'y', 'width', 'height'))
    values = (width, left, top, span, depth)
    if (rect.get('hidden') or rect.get('clipped')
            or any(type(n) not in (int, float) for n in values) or not np.isfinite(values).all()
            or width <= 0 or min(left, top) < 0 or span <= 0):
        raise ValueError('Invalid or clipped lens')
    scale = pixels / width
    x = round((left + 0.66 * span) * scale)
    y = round(top * scale)
    end = x + round(22 * scale)
    bottom = y + round(96 * scale)
    if (round(depth * scale) != round(96 * scale) or bottom > height
            or not x < end <= round((left + span) * scale) <= pixels):
        raise ValueError('Lens or sampling band outside capture')
    return slice(y, bottom), slice(x, end)


def silhouette(lens, bare, expected: tuple, pad: int) -> tuple:
    """Locate the mobile lens independently of the sampling strip, with room for drift."""
    if lens.shape != bare.shape or lens.ndim != 3 or lens.shape[2] != 3:
        raise ValueError('Mismatched RGB captures')
    left, top, right, bottom = expected
    height, width = lens.shape[:2]
    if (pad < 1 or left >= right or top >= bottom
            or min(left, top, width - right, height - bottom) < pad):
        raise ValueError('Invalid or clipped lens search area')
    area = np.s_[top-pad:bottom+pad, left-pad:right+pad]
    # Ignore small color differences and sparse highlights outside the rounded corners.
    changed = np.abs(lens[area].astype(np.int16) - bare[area].astype(np.int16)).max(axis=2) > 3
    rows = np.flatnonzero(changed.mean(axis=1) > .4)
    cols = np.flatnonzero(changed.mean(axis=0) > .3)
    if not rows.size or not cols.size:
        raise ValueError('Missing lens silhouette')
    return (left - pad + int(cols[0]), top - pad + int(rows[0]),
            left - pad + int(cols[-1]) + 1, top - pad + int(rows[-1]) + 1)


def check_silhouettes(boxes: list, expected: tuple) -> None:
    if len(boxes) != 16:
        raise ValueError('Need exactly 16 mobile lens pairs')
    for index, box in enumerate(boxes):
        if box is None or box != expected:
            raise ValueError(f'Lens frame {index}: expected {expected}, observed {box}')


def compare(raw, lens, scale):
    """Measure inward displacement on both sides, in logical points."""
    if (not np.isfinite(scale) or scale <= 0 or raw.ndim != 3 or raw.shape[1] != round(96 * scale)
            or raw.shape != lens.shape or len(raw) < 3 or not np.isfinite([raw, lens]).all()):
        raise ValueError("Need at least three matched, finite profile pairs")

    def corr(a, b):
        a = a.astype(float) - a.mean(axis=(0, 1))
        b = b.astype(float) - b.mean(axis=(0, 1))
        return float((a * b).sum() / max(1, np.linalg.norm(a) * np.linalg.norm(b)))

    def match(a, b, start, end, offsets):
        start, end = round(start * scale), round(end * scale)
        scores = {i: corr(a[:, start + round(i * scale):end + round(i * scale)],
                          b[:, start:end]) for i in offsets}
        best = max(scores, key=scores.get)
        return {"shift": best, "correlation": round(scores[best], 4),
                "gain": round(scores[best] - scores[0], 4)}

    top = match(raw, lens, 2, 8, range(14))
    bottom = match(raw[:, ::-1], lens[:, ::-1], 2, 8, range(14))
    center = match(raw, lens, 24, 72, range(-12, 13))
    motion = float(np.std(lens, axis=0).mean())
    refracted = (motion > 2 and abs(center["shift"]) <= 2 and center["correlation"] > 0.65
                 and all(edge["shift"] >= 3 and edge["gain"] > 0.05
                         and edge["correlation"] > 0.58 for edge in (top, bottom)))
    return dict(refracted=bool(refracted), motion=round(motion, 3),
                top=top, bottom=bottom, center=center)


def steps(platform=None):
    name = "MobileCapture" if platform == "android" else "Capture"
    fixture = Path(__file__).resolve().parents[2] / f"packages/nsh-liquid-glass/example/{name}.fixture.tsx"
    print(fixture.read_text(encoding="utf-8"), end="")


def measure(folder, platform, *, verify_geometry=False):
    if verify_geometry and platform != 'android':
        raise ValueError('Silhouette validation requires the Android capture fixture')
    log = (folder / "capture.log").read_text(encoding="utf8", errors="replace")
    records = [json.loads(line.split("GLASS ", 1)[1]) for line in log.splitlines() if "GLASS {" in line]
    if len(records) != 2 or not records[-1].get("interactions"):
        raise ValueError("Incomplete gallery run")
    backend = "native" if platform in ("macos", "android") else "shader"
    route = records[-1].get("route")
    if not isinstance(route, list) or len(route) != 1 or str(route[0]).split() != [platform, "·", backend, "requested"]:
        raise ValueError(f"Expected {platform} {backend} capture, observed {route!r}")
    rect = records[0]["lens"]
    width = records[0]["gallery"]["width"]

    # The report packs sixteen full-size frames in each lossless 4x4 sheet.
    sheets = {}
    def image(name):
        path = folder / (name + ".png")
        if path.is_file():
            with Image.open(path) as im:
                return np.asarray(im.convert("RGB"), dtype=float)
        kind = name.rstrip("0123456789")
        if kind in ("bare", "lens") and kind != name:
            if kind not in sheets:
                with Image.open(folder / (kind + ".webp")) as im:
                    sheets[kind] = im.convert("RGB")
            sheet = sheets[kind]
            w, h = sheet.width // 4, sheet.height // 4
            row, col = divmod(int(name[len(kind):]), 4)
            return np.asarray(sheet.crop((col*w, row*h, (col+1)*w, (row+1)*h)), dtype=float)
        with Image.open(folder / (name + ".webp")) as im:
            return np.asarray(im.convert("RGB"), dtype=float)

    first = image("lens0")
    rows, cols = profile_bounds(rect, width, first.shape)
    scale = first.shape[1] / width

    edge = max(1, round(rect["x"] * scale / 3))
    expected = (round(rect['x'] * scale), rows.start,
                round((rect['x'] + rect['width']) * scale), rows.stop)
    profiles = [[], []]
    boxes = []
    mismatch = 0.
    for i in range(16):
        bare, lens = image(f'bare{i}'), first if i == 0 else image(f'lens{i}')
        for samples, pixels in zip(profiles, (bare, lens)):
            if pixels.shape != first.shape:
                raise ValueError('Capture dimensions changed')
            samples.append(pixels[rows, cols].mean(axis=1))
        mismatch = max(mismatch, float(np.abs(lens[rows, edge] - bare[rows, edge]).mean()))
        if verify_geometry:
            boxes.append(silhouette(lens, bare, expected, round(10 * scale)))
        del bare, lens
    if verify_geometry:
        check_silhouettes(boxes, expected)
    result = compare(*(np.stack(samples) for samples in profiles), scale)
    if verify_geometry:
        result['silhouettes'] = boxes
    if mismatch > 2:
        raise ValueError(f"Unmatched scroll positions (MAE {mismatch:.2f})")
    button = records[0]["count"]
    inset = round(7 * scale)
    def face(name):
        x, y, w, h = (round(button[k] * scale) for k in ("x", "y", "width", "height"))
        return image(name)[y+inset:y+h-inset, x+inset:x+w-inset]
    if platform != "android":
        result["hover_mae"] = round(float(np.abs(face("button") - face("feedback")).mean()), 2)
        if platform in ("windows", "linux") and result["hover_mae"] < 6:
            raise ValueError(f"Button hover is obscured (MAE {result['hover_mae']})")
    result["outside_mae"] = round(mismatch, 3)
    result["idle_mae"] = round(float(np.abs(image("lens15") - image("idle")).mean()), 4)
    result.update(platform=platform, scale=scale, rect=rect, **records[-1])
    result["observation"] = "refraction" if result["refracted"] else "unverified"
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--steps", action="store_true")
    parser.add_argument("--platform", choices=["macos", "linux", "windows", "android"])
    parser.add_argument('--verify-geometry', action='store_true', help='Check every Android lens outline')
    parser.add_argument("--folder", type=Path)
    args = parser.parse_args()
    if args.steps:
        steps(args.platform)
    elif args.folder and args.platform:
        result = measure(args.folder, args.platform, verify_geometry=args.verify_geometry)
        print(json.dumps(result, indent=2))
        if not result["refracted"]:
            raise SystemExit("Refraction was not demonstrated")
    else:
        parser.error("Use --steps or --folder PATH --platform OS")
