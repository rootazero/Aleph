from functools import cache
from qa.incremental_edits.edits import POINTS, git, digest, variants

BASE = "c3f9d9beb6392188d27cd3c02216b31d9ad57af4"
NEW = "09ad67301985d3a8f094b9c34cb02903d7a1f0e7"
OLD = "59b61ff55876b28819642d0a68b638cfad99a8cd"
PATHS = {
    "N": POINTS["nsh"][0],
    "C": POINTS["client"][0],
    "rpc": "shared/client/src/connection.rs",
}


@cache
def sources():
    rpc = ":" + PATHS["rpc"]
    data = {}
    if git("rev-parse", NEW + "^").decode().strip() != OLD:
        raise ValueError("parent")
    for version, rev, blob in [
        ("new", NEW, "96b194d42365d92218c7ed36d139c383406d35c0"),
        ("old", OLD, "b5be8e62bfdc302f9a04351d9037546ed077a75c"),
    ]:
        if git("rev-parse", rev + rpc).decode().strip() != blob:
            raise ValueError("RPC blob")
        data[version] = git("show", blob)
    if data["new"] != git("show", BASE + rpc):
        raise ValueError("baseline")
    out = {"rpc": data}
    for e, key in [("N", "nsh"), ("C", "client")]:
        path, anchor = POINTS[key]
        orig = git("show", BASE + ":" + path)
        a, b = variants(orig, dict(anchor=anchor, sha=digest(orig)))
        out[e] = dict(original=orig, A=a, B=b)
    return out


def manifest():
    return {
        e: dict(path=PATHS[e], hashes={k: digest(b) for k, b in states.items()})
        for e, states in sources().items()
    }


def schedule():
    rows = []
    for phase in [1, 2]:
        for n in range(1, 8):
            labels = ["N+", "C-", "N-", "C+"]
            k = (n - 1) % 4
            labels = labels[k:] + labels[:k]
            forward = (phase + n) % 2 == 0
            labels = ["H+" if forward else "H-"] + labels
            for e, order in labels if phase == 1 else labels[::-1]:
                for version in ["old", "new"] if order == "+" else ["new", "old"]:
                    rows.append(
                        dict(
                            phase=phase,
                            round=n,
                            edit="hot" if e == "H" else e,
                            order=order,
                            version=version,
                            slot="X" if (version == "old") == (phase == 1) else "Y",
                            direction="--" if e == "H" else ("AB" if forward else "BA"),
                        )
                    )
    return rows


def validate_rows(rows):
    if rows != schedule():
        raise ValueError("missing, duplicate or mismatched schedule member")
