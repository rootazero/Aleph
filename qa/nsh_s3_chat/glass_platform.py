"""Drive the standalone NSH gallery and compare paired bare/lens captures."""

import argparse
import json
from pathlib import Path

import numpy as np
from PIL import Image


def compare(raw, lens, scale):
    """Measure inward displacement on both sides, in logical points."""
    if raw.shape != lens.shape or len(raw) < 3 or not np.isfinite([raw, lens]).all():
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


def steps():
    # Run in a copied gallery. Allow slow software compositors to finish.
    print("""import { open, test } from "nsh/test";
test("glass capture", async () => {
const app = await open("./App.tsx")
const snap = async name => { await app.wait(280); await app.screenshot(name + ".png"); }
const press = async id => app.press("id:" + id)
const log = data => console.log("GLASS " + JSON.stringify(data))
log({lens:app.layout("id:lens"),gallery:app.layout("id:gallery"),tree:app.accessibility()})
const distances = [17,29,41,53,26,34,12,19,32,15,28,43,16,22,39]
const sweep = async label => { await snap(label+0); for(let i=0;i<distances.length;++i) { await app.scroll("id:bands", distances[i]); await snap(label+(i+1)); } }
await snap("start")
await sweep("lens")
await app.wait(1100)
await snap("idle")
if (app.enabled("id:motion")) await press("motion")
await press("top")
await press("scene")
await press("scene")
await sweep("bare")
await press("scene")
await press("top")
await press("count")
if (!app.shows("Count 1") || app.enabled("id:disabled")) throw Error("disabled or count")
await press("reset")
await app.hover("id:lake")
if (!app.accessibility("id:hill").selected) throw Error("selected")
await snap("hover")
await press("lake")
const delays = []
for (let i=0;i<5;++i) { const t=Date.now(); await press("menu"); await app.waitFor("id:close"); delays.push(Date.now()-t); if(!i) await snap("menu"); await press("close"); }
await app.type("id:editor","Jade")
await press("tone")
await snap("dark")
await press("tone")
await press("material")
await snap("clear")
await press("material")
await snap("solid")
await press("material")
if (app.count("id:editor") !== 1 || app.value("id:editor") !== "Jade") throw Error("draft")
await press("bottom")
await snap("end")
await press("top")
await snap("restored")
log({interactions:true,popup_ms:delays,route:app.texts("id:route")})
}, 150000);""")


def measure(folder, platform):
    log = (folder / "capture.log").read_text(encoding="utf8", errors="replace")
    records = [json.loads(line.split("GLASS ", 1)[1]) for line in log.splitlines() if "GLASS {" in line]
    if len(records) != 2 or not records[-1].get("interactions"):
        raise ValueError("Incomplete gallery run")
    rect = records[0]["lens"]
    width = records[0]["gallery"]["width"]

    def image(name):
        with Image.open(folder / (name + ".png")) as im:
            return np.asarray(im.convert("RGB"), dtype=float)

    first = image("lens0")
    scale = first.shape[1] / width
    y = round(rect["y"] * scale)
    x = round((rect["x"] + 0.66 * rect["width"]) * scale)

    def profile(name):
        pixels = image(name)
        if pixels.shape != first.shape:
            raise ValueError("Capture dimensions changed")
        return pixels[y:y + round(96 * scale), x:x + round(22 * scale)].mean(axis=1)

    result = compare(*(np.stack([profile(f"{kind}{i}") for i in range(16)])
                       for kind in ("bare", "lens")), scale)
    edge = max(1, round(rect["x"] * scale / 3))
    def outside(name):
        return image(name)[y:y + round(96 * scale), edge]
    mismatch = max(float(np.abs(outside(f"lens{i}") - outside(f"bare{i}")).mean())
                   for i in range(16))
    if mismatch > 2:
        raise ValueError(f"Unmatched scroll positions (MAE {mismatch:.2f})")
    result["outside_mae"] = round(mismatch, 3)
    result["idle_mae"] = round(float(np.abs(image("lens15") - image("idle")).mean()), 4)
    result.update(platform=platform, scale=scale, rect=rect, **records[-1])
    result["observation"] = "refraction" if result["refracted"] else "unverified"
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--steps", action="store_true")
    parser.add_argument("--platform", choices=["macos", "linux", "windows"])
    parser.add_argument("--folder", type=Path)
    args = parser.parse_args()
    if args.steps:
        steps()
    elif args.folder and args.platform:
        print(json.dumps(measure(args.folder, args.platform), indent=2))
    else:
        parser.error("Use --steps or --folder PATH --platform OS")
