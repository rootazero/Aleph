"""Read immutable Git objects. No checkout or Cargo invocation."""

import os
import re
import subprocess
import tomllib
from pathlib import PurePosixPath


def git(*args, data=None):
    return subprocess.check_output(
        ["git", "--no-replace-objects", "-c", "diff.renameLimit=0", *args],
        input=data,
        env={**os.environ, "GIT_NO_LAZY_FETCH": "1", "GIT_OPTIONAL_LOCKS": "0"},
    )


def blobs(ids):
    if not ids:
        return {}
    buf = git(
        "cat-file", "--batch", data="".join(i + "\n" for i in sorted(ids)).encode()
    )
    out = {}
    pos = 0
    while pos < len(buf):
        end = buf.index(b"\n", pos)
        oid, kind, size = buf[pos:end].split()
        if kind != b"blob":
            raise ValueError(oid)
        pos = end + 1
        out[oid.decode()] = buf[pos : pos + int(size)]
        pos += int(size) + 1
    return out


def changes(ids):
    rows = {i: dict(id=i, files=[]) for i in ids}
    fields = iter(
        git(
            "diff-tree",
            "--stdin",
            "--root",
            "-r",
            "--raw",
            "-z",
            "--no-abbrev",
            "-M50%",
            "-l0",
            data="".join(i + "\n" for i in ids).encode(),
        ).split(b"\0")[:-1]
    )
    for field in fields:
        if not field.startswith(b":"):
            row = rows[field.decode()]
            continue
        before, after, a, b, status = field[1:].decode().split()
        f = dict(status=status, a=a, b=b)
        if status.startswith("R"):
            f["old"] = os.fsdecode(next(fields))
        f["path"] = os.fsdecode(next(fields))
        if "160000" in (before, after):
            f["submodule"] = True
        row["files"].append(f)
    return list(rows.values())


def owner(path, packages):
    if path.startswith("interfaces/panel/") and path.endswith(
        (".tsx", ".ts", ".js", ".mjs", ".json")
    ):
        return "panel-web"
    for parent in PurePosixPath(path).parents:
        if str(parent) in packages and (
            str(parent) != "."
            or path.startswith(("src/", "tests/", "benches/"))
            or path == "build.rs"
        ):
            return packages[str(parent)]
    return None


def category(path, package):
    p = PurePosixPath(path)
    if p.name in (
        "Cargo.toml",
        "Cargo.lock",
        "package.json",
        "package-lock.json",
        "tsconfig.json",
    ):
        return "dependency-or-feature"
    if p.name == "justfile" or ".cargo" in p.parts:
        return "build-config"
    if path.startswith("scripts/") or "examples" in p.parts:
        return "tool-or-example"
    if path.startswith(("docs/", ".github/")) or p.suffix == ".md":
        return "docs-or-ci"
    if (
        path.startswith("qa/")
        or p.name == "test_support.rs"
        or any(part.endswith("_tests") for part in p.parts[:-1])
        or set(p.parts) & {"tests", "test", "benches", "fixtures", "__tests__"}
        or re.search(r"(^tests?\.rs$|_tests?\.rs$|\.(test|spec)\.)", p.name)
    ):
        return "test"
    if set(p.parts) & {"generated", "dist", "target"} or ".generated." in p.name:
        return "generated"
    if not package:
        return "unclassified"
    if package == "panel-web" and (
        p.suffix in (".ts", ".tsx", ".js") or p.name in ("nsh.json", "theme.json")
    ):
        return "source"
    if p.suffix == ".rs" and ("src" in p.parts or p.name == "build.rs"):
        return "source"
    if path == "src/bin/aleph-server/Info.plist":
        return "source"
    return "unclassified"


# Compare outside conventional, top-level Rust test modules. Keep string whitespace.
TEST = re.compile(
    rb"(?m)^(?:#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+|(?:#\[cfg\(test\)\]\s*)?#\[(?:tokio::)?test\]\s*(?:async )?fn [^\n{]+)\s*\{(?:[^{}\n]*\}|[\s\S]*?^\})"
)
TOKENS = re.compile(rb'"(?:[^"\\]|\\.)*"|\w+|[^\s]')


# Reviewed diffs outside the conventional top-level test layout, and pure
# module declaration reordering. Never infer intent from a commit subject.
AUDITED = {
    (
        "157658bfa2e0465b8b28d1702d646e3e0450f0c4",
        "desktop/shared/src/shell_auth/install/local_debian.rs",
    ): "test-block",
    (
        "10186152b06ba5235e700e1214a618924186af2a",
        "src/gateway/interfaces/webhook/process.rs",
    ): "test-block",
    (
        "f2abe1af37f2fc87fdf4f9ec0416d08cad05aa30",
        "shared/client/src/credential_store.rs",
    ): "test-block",
    (
        "0c3f7c576e1e3dfb7b94e8c60689645e157df48a",
        "interfaces/tui/src/tui/keys.rs",
    ): "test-block",
    (
        "dc6df3484020c7123158c29160a8a7efc5337e61",
        "interfaces/tui/src/tui/keys.rs",
    ): "test-block",
    (
        "5f45f0d575a4b100aee211fc7f1105782aa8f37c",
        "src/builtin_tools/process_registry.rs",
    ): "test-block",
    (
        "f77466dc1a08ee197b66d24e01c0e570b8b12005",
        "src/gateway/interfaces/mod.rs",
    ): "format",
    (
        "7cb2f283985094a34e614672aa32d7b3f9b7405b",
        "shared/protocol/src/lib.rs",
    ): "format",
}


def reason(f, content):
    if f.get("submodule"):
        return "submodule"
    if f["status"] == "D":
        return "deleted"
    if f["a"] == f["b"]:
        return "move-or-mode"
    kind = category(f["path"], f["owner"])
    if kind != "source":
        return kind
    a, b = content.get(f["a"], b""), content[f["b"]]
    if b"@generated" in b[:256]:
        return "generated"
    if (
        f["path"].endswith(".rs")
        and TEST.sub(b"", a).strip() == TEST.sub(b"", b).strip()
        and (TEST.search(a) or TEST.search(b))
    ):
        return "test-block"
    if TOKENS.findall(a) == TOKENS.findall(b):
        return "format"
    return "source"


def scan(base: str, limit: int = 500) -> list[dict]:
    if git("rev-parse", "--is-shallow-repository").strip() != b"false":
        raise ValueError("shallow history")
    ids = (
        git("rev-list", "--topo-order", "--no-merges", f"--max-count={limit}", base)
        .decode()
        .splitlines()
    )
    rows = changes(ids)
    tree = {}
    for item in git("ls-tree", "-rz", base).split(b"\0")[:-1]:
        meta, path = item.split(b"\t", 1)
        tree[os.fsdecode(path)] = meta.split()[2].decode()
    files = [f for r in rows for f in r["files"]]
    manifests = {
        p: oid
        for p, oid in tree.items()
        if PurePosixPath(p).name == "Cargo.toml"
        and not p.startswith(("qa/", "docs/", "examples/"))
    }
    needed = set(manifests.values())
    for f in files:
        if not f.get("submodule") and f["path"].endswith(
            (".rs", ".ts", ".tsx", ".js", ".json", ".plist", "Cargo.toml")
        ):
            needed.update(i for i in (f["a"], f["b"]) if i.strip("0"))
    content = blobs(needed)
    packages = {
        str(PurePosixPath(p).parent): tomllib.loads(content[oid].decode())["package"][
            "name"
        ]
        for p, oid in manifests.items()
        if "package" in tomllib.loads(content[oid].decode())
    }
    aliases = {}
    for r in rows:
        owners = set()
        for f in r["files"]:
            p = f["path"]
            target = aliases.get(p, p if p in tree else None)
            f["owner"] = owner(p, packages)
            owners.add(f["owner"])
            if "old" in f:
                f["old_owner"] = owner(f["old"], packages)
                owners.add(f["old_owner"])
                aliases[f["old"]] = target if f["old"] not in tree else None
                aliases[p] = None
            if f["status"] == "A":
                aliases[p] = None
            f["kind"] = AUDITED.get((r["id"], p)) or reason(f, content)
            if f["kind"] == "source":
                if target and category(target, owner(target, packages)) == "source":
                    f["candidate"] = target
                    if p.endswith(".rs") and any(
                        re.search(
                            rb"#\[(?:cfg\(test\)|(?:tokio::)?test)\]",
                            content.get(f[key], b""),
                        )
                        for key in ("a", "b")
                    ):
                        f["review"] = "possible-inline-tests"
                else:
                    f["kind"] = "obsolete-or-ambiguous"
        r["scope"] = (
            "cross"
            if len(owners - {None}) > 1
            else "mixed"
            if None in owners
            else "package"
        )
        for f in r["files"]:
            if f["path"].endswith("/Cargo.toml") and not f["path"].startswith(
                ("qa/", "docs/", "examples/")
            ):
                root = str(PurePosixPath(f["path"]).parent)
                manifest = tomllib.loads(content.get(f["a"], b"").decode())
                if "package" in manifest:
                    packages[root] = manifest["package"]["name"]
                else:
                    packages.pop(root, None)
    return rows


def rank(rows: list[dict]) -> list[dict]:
    counts = {}
    for row in rows:
        for path in {f["candidate"] for f in row["files"] if "candidate" in f}:
            c = counts.setdefault(
                path, dict(path=path, single=0, package=0, cross=0, mixed=0, total=0)
            )
            c["total"] += 1
            c[row["scope"]] += 1
            c["single"] += int(len(row["files"]) == 1 and "old" not in row["files"][0])
    return sorted(
        counts.values(),
        key=lambda c: (
            -c["single"],
            -c["package"],
            -c["total"],
            os.fsencode(c["path"]),
        ),
    )
