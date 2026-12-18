"""Recheck the NSH signal and reconstruct the full evidence from raw runs."""

from pathlib import Path
import hashlib
import json
import re
import sys
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import run


def recheck():
    return [dict(r, index=r["index"] + 8) for r in run.schedule() if r["edit"] == "nsh"]


def rpc_diff():
    parent = run.git("rev-parse", "09ad673019^").decode().strip()
    if parent != "59b61ff55876b28819642d0a68b638cfad99a8cd" or run.git(
        "diff", "09ad673019", run.BASE, "--", run.RPC
    ):
        raise ValueError("RPC scope changed")
    for version, rev in [("old", parent), ("new", run.BASE)]:
        if (
            run.git("rev-parse", rev + ":" + run.RPC).decode().strip()
            != run.BLOBS[version]
        ):
            raise ValueError(version)
    return run.digest(
        run.git("diff", "--no-color", "--abbrev=10", parent, run.BASE, "--", run.RPC)
    )


def generate(R):
    rows = run.schedule() + recheck()
    if run.pending(rows, R):
        raise ValueError("missing samples")
    s = run.summary(R)
    with patch.object(run, "schedule", return_value=recheck()):
        s["repeat"] = run.summary(R)["groups"]
    platform = (R / "platform").read_text()
    version, build = [
        re.search(k + r":\s+(\S+)", platform)[1]
        for k in ["ProductVersion", "BuildVersion"]
    ]
    os_name = (
        "macOS "
        + version
        + " "
        + build
        + " "
        + s["environment"]["versions"]["rustc -vV"]
        .split("host: ")[1]
        .split("-")[0]
        .replace("aarch64", "arm64")
    )
    ld = re.search("PROJECT:(ld-[0-9.]+)", platform)[1]
    s["timings"] = {}
    for f in sorted(R.glob("*.probe")):
        d = json.loads(f.read_text())
        t = (R / d["folder"] / "timing.html").read_text()
        units = json.JSONDecoder().raw_decode(t.split("const UNIT_DATA = ")[1])[0]
        s["timings"][f.stem] = {
            "folder": d["folder"],
            "units": [
                {
                    k: u[k]
                    for k in (
                        "name",
                        "target",
                        "features",
                        "start",
                        "duration",
                        "sections",
                    )
                }
                for u in units
            ],
            "proof": d["proof"],
        }
    h = [
        a.splitlines()
        for a in run.git(
            "log",
            run.BASE,
            "--no-merges",
            "-200",
            "--format=@%H",
            "--name-only",
            "--",
            "src",
            "shared/client",
            "interfaces/cli",
            "interfaces/tui",
            "desktop/nsh-shell",
        )
        .decode()
        .split("@")[1:]
    ]
    s["history"] = {
        "commits": [c[0] for c in h],
        "paths": {
            p: sum(any(x.startswith(p) for x in c) for c in h)
            for p in (
                "src/",
                "src/harness/agent/",
                "src/tools/scoped/",
                "src/gateway/execution_engine/",
                "shared/client/",
                "desktop/nsh-shell/",
                "interfaces/cli/",
                "interfaces/tui/",
                "src/tools/scoped/dispatch.rs",
                "src/harness/agent/prompt.rs",
                "src/gateway/execution_engine/shell_authority.rs",
            )
        },
    }
    s["platform"] = {
        "os": os_name,
        "ld": ld,
        "jobs": 8,
        "profile": "dev",
        "offline": True,
        "git": run.BLOBS,
    }
    s["artifacts"] = {}
    dirs = set()
    raw = []
    for row in rows:
        f = R / (run.key(row) + ".json")
        a = json.loads(f.read_bytes())
        if "row" not in a:
            continue
        v = a["row"]
        folder = R / v["folder"]
        dirs.add(folder)
        assert len(v["rebuilt"]) > 0 or v["edit"] == "hot"
        for phase in ("warm", "formal"):
            assert "Blocking waiting" not in (folder / (phase + ".err")).read_text()
            sha = json.loads((folder / (phase + ".sha")).read_bytes())
            assert (
                sha["shared/client/src/connection.rs"]
                == hashlib.sha256(
                    run.git("cat-file", "blob", s["platform"]["git"][v["version"]])
                ).hexdigest()
            )
            if v["edit"] != "hot":
                assert (
                    sha[json.loads((folder / "context").read_bytes())["path"]]
                    == hashlib.sha256(
                        (
                            folder / ("first" if phase == "formal" else "second")
                        ).read_bytes()
                    ).hexdigest()
                )
        s["artifacts"][f.stem] = dict(
            folder=v["folder"], sha256=hashlib.sha256(f.read_bytes()).hexdigest()
        )
    if len(dirs) != 301:
        raise ValueError("invalid sample count")
    (R / "machine.json").write_text(json.dumps(s, indent=2, ensure_ascii=False) + "\n")
    lines = []
    appendix = []
    labels = {
        "prompt": "Prompt",
        "dispatch": "调度",
        "gateway": "授权",
        "hot": "热空跑",
        "shell": "纯壳",
        "client": "共享",
        "cli": "调用端",
        "tui": "调用端",
        "nsh": "调用端",
    }
    for batch in ["groups", "repeat"]:
        for k, g in s[batch].items():
            t, e, o = k.split("/")
            name = (
                ("复核 " if batch == "repeat" else "")
                + t
                + " "
                + labels[e]
                + {"forward": " 正序", "reverse": " 反序", "single": ""}[o]
            )
            row = [name]
            targets = []
            for v in ["old", "new"]:
                if v not in g:
                    row.append("")
                    targets.append("")
                    continue
                a = g[v]
                row.append("%.4f" % a["median"])
                targets.append("、".join(x[1] for x in a["rebuilt"]) or "无")
                samples = " / ".join(
                    "%.4f" % i + ("*" if i in a["outliers"] else "")
                    for i in a["samples"]
                )
                appendix.append(
                    "| "
                    + name
                    + (" 前" if v == "old" else " 后" if "old" in g else " 现状")
                    + " | "
                    + samples
                    + " | %.4f |" % a["iqr"]
                )
            if "old" in g:
                a, b = g["old"]["median"], g["new"]["median"]
                change = "%+.4f（%+.2f%%，%.3f×）" % (b - a, 100 * (b / a - 1), a / b)
            else:
                change = ""
            row.extend([change, *targets])
            lines.append("| " + " | ".join(row) + " |")
            if "paired" in g:
                p = g["paired"]
                raw.append(
                    "| "
                    + name
                    + " | "
                    + " / ".join("%+.4f" % x for x in p["samples"])
                    + " | %+.4f | %.4f | %d/7 |"
                    % (p["median"], p["iqr"], sum(x > 0 for x in p["samples"]))
                )
    (R / "tables").write_text(
        "\n".join(lines)
        + "\n\n### 9.3 同轮差值\n\n正值表示新版更慢，按轮次记录。\n\n| 场景 | 后减前（秒） | 配对差中位数 | IQR | 变慢对数 |\n|---|---|---:|---:|---:|\n"
        + "\n".join(raw)
        + "\n\n### 9.4 正式样本与异常复核\n\n星号标记超出含端点四分位距 1.5 倍围栏的样本，全部参与统计。每行按时间排列，单位为秒。\n\n| 场景 | 7 次样本 | IQR |\n|---|---|---:|\n"
        + "\n".join(appendix)
        + "\n"
    )
    with (R / "critical.md").open("w") as out:
        for edit in ["prompt", "dispatch", "gateway"]:
            lib, binary = s["timings"]["server-new-" + edit]["units"]
            (standalone,) = s["timings"]["lib-new-" + edit]["units"]
            print(
                "| %s | %.2f | %.2f | %.2f | %.2f |"
                % (
                    labels[edit],
                    lib["duration"],
                    lib["sections"][0][1]["end"],
                    binary["duration"],
                    standalone["duration"],
                ),
                file=out,
            )


if __name__ == "__main__":
    action, directory = sys.argv[1:]
    archive = Path(directory).resolve()
    print("RPC diff SHA-256", rpc_diff())
    if action == "repeat":
        if run.pending(run.schedule(), archive):
            raise ValueError("finish main matrix first")
        with patch.object(run, "schedule", return_value=recheck()):
            run.main("run", archive)
    elif action == "report":
        generate(archive)
    else:
        raise ValueError(action)
