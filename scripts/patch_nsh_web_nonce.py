#!/usr/bin/env python3
"""Give the NSH 0.8.0 browser import map access to the Gateway's document nonce."""

import hashlib
from pathlib import Path
import re
import sys


IMPORT_MAP = b"n.type=`importmap`,n.textContent=JSON.stringify(t)"
NONCED_IMPORT_MAP = (
    b"n.type=`importmap`,"
    b"n.nonce=document.querySelector(`script[data-aleph-nsh-boot]`)?.nonce??``,"
    b"n.textContent=JSON.stringify(t)"
)


def digest(content):
    return hashlib.sha256(content).hexdigest()[:10]


def discard_compressed(path):
    for extension in (".br", ".gz"):
        path.with_name(path.name + extension).unlink(missing_ok=True)


def patch_package(package):
    index = package / "index.html"
    html = index.read_bytes()
    boot = re.findall(rb'<script type="module" src="nsh-start\.[0-9a-f]{10}\.js">', html)
    roots = re.findall(rb'<link rel="modulepreload" href="\./(nsh\.[0-9a-f]{10}\.js)">', html)
    if len(boot) != 1 or len(roots) != 1 or html.count(roots[0]) != 2:
        raise ValueError("unexpected NSH web entry; inspect the package generator")

    root = package / roots[0].decode("ascii")
    root_code = root.read_bytes()
    browsers = re.findall(rb'\./(browser\.[0-9a-f]{10})/runtime\.js', root_code)
    if len(browsers) != 1:
        raise ValueError("unexpected NSH browser runtime reference")

    browser = package / browsers[0].decode("ascii")
    runtime = browser / "runtime.js"
    runtime_code = runtime.read_bytes()
    if runtime_code.count(IMPORT_MAP) != 1:
        raise ValueError("unexpected NSH import map writer; inspect nonce support upstream")

    runtime_code = runtime_code.replace(IMPORT_MAP, NONCED_IMPORT_MAP)
    browser_name = f"browser.{digest(browsers[0] + runtime_code)}"
    root_code = root_code.replace(browsers[0], browser_name.encode("ascii"), 1)
    root_name = f"nsh.{digest(root_code)}.js"
    html = html.replace(roots[0], root_name.encode("ascii"))
    html = html.replace(boot[0], boot[0].replace(b" src=", b" data-aleph-nsh-boot src="))

    runtime.write_bytes(runtime_code)
    discard_compressed(runtime)
    browser.rename(package / browser_name)
    (package / root_name).write_bytes(root_code)
    root.unlink()
    discard_compressed(root)
    index.write_bytes(html)
    discard_compressed(index)


if __name__ == "__main__":
    patch_package(Path(sys.argv[1]))
