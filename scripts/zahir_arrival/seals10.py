import json
import re
from uuid import UUID
from records9 import require, file_hash

SEAL = "chain.json"


def digest(value):
    require(isinstance(value, str) and re.fullmatch("[a-f0-9]{64}", value), "digest")
    return value


def encoded(obj):
    return json.dumps(
        obj, sort_keys=True, ensure_ascii=False, allow_nan=False, separators=(",", ":")
    ).encode()


def manifest(root, previous, expected, closed):
    require(root.resolve() == root.absolute() and root.is_dir(), "unsafe root")
    files = {}
    dirs = set()
    for path in root.rglob("*"):
        name = path.relative_to(root).as_posix()
        require(not path.is_symlink(), "link")
        if path.is_dir():
            dirs.add(name)
            continue
        require(path.is_file() and path.stat().st_nlink == 1, "unsafe entry")
        files[name] = file_hash(path)
    require(
        SEAL not in expected
        and files.keys() == expected | ({SEAL} if closed else set()),
        "inventory",
    )
    require(
        all(any(n.startswith(d + "/") for n in expected) for d in dirs),
        "extra directory",
    )
    files.pop(SEAL, None)
    return encoded(dict(version="r10-v1", previous=digest(previous), files=files))


def seal(root, previous, expected):
    data = manifest(root, previous, expected, False)
    with (root / SEAL).open("xb") as f:
        f.write(data)
    return file_hash(root / SEAL)


def verify(root, previous, expected, digest):
    data = manifest(root, previous, expected, True)
    require(
        file_hash(root / SEAL) == digest and (root / SEAL).read_bytes() == data, "chain"
    )


def claim(seen, arm):
    i = arm["identity"]
    pid, start = i["pid"], i["start"]
    require(
        all(type(x) is int and x > 0 for x in (pid, start))
        and isinstance(i["boot"], str)
        and i["boot"],
        "process",
    )
    require(isinstance(i["uuid"], str) and str(UUID(i["uuid"])) == i["uuid"], "uuid")
    keys = [
        ("pid", pid),
        ("start", i["boot"], start),
        ("uuid", i["uuid"]),
        ("raw", digest(arm["digest"])),
    ]
    require(not any(k in seen for k in keys), "reused evidence")
    seen.update(dict.fromkeys(keys, True))
