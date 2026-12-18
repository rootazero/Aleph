import sys
from decimal import Decimal
from statistics import median, quantiles
from pathlib import Path
from qa.incremental_edits.evidence import stats
from qa.incremental_edits.edits import git, digest
from .storage import save, load, check, encoded
from .matrix import schedule, validate_rows, BASE, PATHS
from .proof import replay


def paired(old, new):
    a, b = stats(old), stats(new)
    diff = [y - x for x, y in zip(old, new, strict=True)]
    delta = b["median"] - a["median"]
    return dict(
        old=a,
        new=b,
        delta=delta,
        pct=100 * delta / a["median"],
        ratio=a["median"] / b["median"],
        pairs=stats(diff),
        slower=sum(v > 0 for v in diff),
    )


def summarize(rows):
    fields = schedule()[0]
    validate_rows([{k: r[k] for k in fields} for r in rows])
    hot = {}
    groups = {}
    layers = {}
    gate = []
    for phase in (1, 2):
        subset = [r for r in rows if r["phase"] == phase]
        controls = {
            v: stats(
                [
                    r["seconds"]
                    for r in subset
                    if r["edit"] == "hot" and r["version"] == v
                ]
            )
            for v in ["old", "new"]
        }
        hot[str(phase)] = controls
        noise = max(c["iqr"] for c in controls.values())
        # Compute the strict decision on decimal inputs, before display rounding.
        bounds = [
            quantiles([Decimal(str(x)) for x in c["samples"]], n=4, method="inclusive")
            for c in controls.values()
        ]
        threshold = max(q[2] - q[0] for q in bounds)
        for edit in "NC":
            for order in "+-":
                members = [
                    r for r in subset if r["edit"] == edit and r["order"] == order
                ]
                old, new = (
                    [r for r in members if r["version"] == v] for v in ("old", "new")
                )
                result = paired(
                    [r["seconds"] for r in old], [r["seconds"] for r in new]
                )
                result["noise"] = noise
                result["rebuilt"] = members[0]["rebuilt"]
                for m in members:
                    check(m["rebuilt"], result["rebuilt"])
                groups[str(phase) + edit + order] = result
                if edit == "N":
                    gate.append(
                        result["slower"] >= 6
                        and median(
                            Decimal(str(y["seconds"])) - Decimal(str(x["seconds"]))
                            for x, y in zip(old, new, strict=True)
                        )
                        > threshold
                    )
                for r, d in zip(new, result["pairs"]["samples"]):
                    for key, val in [
                        ("方向" + r["direction"], d),
                        ("新减旧", d),
                        ("Y减X", d if r["slot"] == "Y" else -d),
                        ("后测减先测", d if order == "+" else -d),
                    ]:
                        layers.setdefault(edit + key, []).append(val)
    return dict(
        hot=hot,
        groups=groups,
        layers={k: stats(v) for k, v in layers.items()},
        gate=all(gate),
        rows=rows,
    )


def render(summary):
    lines = [
        "## 13. NSH 调用端 RPC 缓存交叉复核",
        "",
        f"基线 {BASE}，批次 {summary['batch']}。单位为秒。N 为调用端，C 为客户端配置。+ 为旧先，− 为新先。版本差恒为新减旧。阶段 1 为 X 旧 Y 新，阶段 2 交换，阶段内交错采样。每格 7 对，另有 28 次热对照。",
        "",
        "|阶段与场景|旧中位数|新中位数|中位数差|变化 %|旧/新|配对差中位数|变慢|空跑阈值|",
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for k, g in summary["groups"].items():
        lines.append(
            f"|{k}|{g['old']['median']:.4f}|{g['new']['median']:.4f}|{g['delta']:+.4f}|{g['pct']:+.2f}|{g['ratio']:.4f}|{g['pairs']['median']:+.4f}|{g['slower']}/7|{g['noise']:.4f}|"
        )

    def nums(xs):
        return " / ".join(f"{v:+.4f}" for v in xs) or "无"

    lines += [
        "",
        "采用含端点四分位数，界外点按 1.5 IQR 标注并保留。每组 IQR 与界外点依次列旧、新、配对差。",
        "",
    ]
    for k, g in summary["groups"].items():
        desc = "，".join(
            f"{g[v]['iqr']:.4f}（{nums(g[v]['outliers'])}）"
            for v in ["old", "new", "pairs"]
        )
        targets = "、".join(t[1] for t in g["rebuilt"])
        lines.append(
            f"- {k} 逐对差 {nums(g['pairs']['samples'])}。IQR {desc}。重编 {targets}。"
        )
    lines += ["", "热对照无重编，分阶段列出中位数、IQR 与界外点。", ""]
    for phase, vs in summary["hot"].items():
        for v, h in vs.items():
            lines.append(
                f"- 阶段 {phase} {v}　{h['median']:.4f}，{h['iqr']:.4f}，{nums(h['outliers'])}。"
            )
    lines += ["", "分层配对差中位数及 IQR 如下。", ""]
    for k, g in sorted(summary["layers"].items()):
        lines.append(f"- {k}　{g['median']:+.4f}，IQR {g['iqr']:.4f}。")
    lines += [
        "",
        "调用端四组全部达到复核门槛。"
        if summary["gate"]
        else "调用端未满足四组同时达标的条件，保留现有 RPC 抽取。",
        "",
    ]
    return "\n".join(lines)


def main(a, out):
    b = load(a / "batch.json")
    first = replay(a, 1)
    check(
        load(a / "sealed.json"),
        dict(phase=1, batch=b["id"], hash=digest(encoded(first))),
    )
    data = summarize(first + replay(a, 2))
    data["batch"] = b["id"]
    data["environment"] = b["inputs"]["tools"]
    data["panel"] = b["inputs"]["panel"]
    data["lock"] = b["inputs"]["lock"]
    data["history"] = {}
    for e in "NC":
        path = PATHS[e]
        data["history"][e] = {}
        for rev in (
            git("log", "--no-merges", "--format=%H", BASE, "--", path)
            .decode()
            .splitlines()
        ):
            files = git("show", "--format=", "--name-only", rev).decode().splitlines()
            data["history"][e][rev] = len(files)
    out.mkdir(parents=True, exist_ok=True)
    save(out / "manifest.json", b["inputs"]["files"])
    save(out / "summary.json", data)
    (out / "section.md").write_text(render(data))


if __name__ == "__main__":
    main(*[Path(v).resolve() for v in sys.argv[1:]])
