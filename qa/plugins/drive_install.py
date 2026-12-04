#!/usr/bin/env python3
"""Check direct installs through the offline server command and Gateway RPC."""

import asyncio
import json
import subprocess
import sys
from pathlib import Path

from drive_command import Conn

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "browser_managed"))
from qa_rpc import Ledger, ws_connect  # noqa: E402


def make_repository(root, name, manifest):
    source = root / name
    metadata = source / ".claude-plugin"
    metadata.mkdir(parents=True)
    (metadata / "plugin.json").write_text(manifest)
    git = ["git", "-C", source, "-c", "core.hooksPath=/dev/null"]
    subprocess.run([*git, "init", "-q"], check=True)
    subprocess.run([*git, "add", "."], check=True)
    subprocess.run([
        *git, "-c", "user.name=Aleph QA", "-c", "user.email=qa@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Install fixture",
    ], check=True)
    return source.as_uri()


async def run(url, root, server, installed):
    checks = Ledger()
    good = make_repository(root, "qa-install-repo", '{"name":"qa-installed-id","version":"1.0.0"}')
    bad = make_repository(root, "qa-malformed-repo", '{"name":')
    offline = subprocess.run([server, "plugins", "install", bad], capture_output=True, text=True, timeout=20)
    malformed = installed / "qa-malformed-repo"
    checks.check("offline CLI fails on a malformed manifest", offline.returncode != 0, offline.stderr.strip())
    checks.check("offline CLI leaves no malformed installation", not malformed.exists())
    listed = subprocess.run([server, "plugins", "list"], capture_output=True, text=True, timeout=20)
    checks.check("offline listing omits the rejected installation",
                 listed.returncode == 0 and malformed.name not in listed.stdout)

    bad_url = make_repository(root, "qa-online-malformed", '{"name":')
    async with ws_connect(url) as ws:
        conn = Conn(ws)
        await conn.call("connect", {"client_info": {"name": "qa-plugin-install"}})
        rejected = await conn.call("plugin.install", {"source": bad_url, "scope": "user"})
        checks.check("Gateway rejects a malformed Git package", "error" in rejected, str(rejected))
        checks.check("Gateway leaves no malformed installation", not (installed / "qa-online-malformed").exists())
        results = await asyncio.gather(*[
            online_install(url, good) for _ in range(2)
        ])
        checks.check("exactly one concurrent Git install succeeds", sum("result" in result for result in results) == 1,
                     str(results))
        manifest = installed / "qa-install-repo" / ".claude-plugin/plugin.json"
        checks.check("published package retains its authored manifest", manifest.is_file() and
                     json.loads(manifest.read_text())["name"] == "qa-installed-id")
        listing = await conn.call("plugins.list", {})
        checks.check("Gateway discovery reports the canonical manifest ID", "g:qa-installed-id" in json.dumps(listing),
                     str(listing))
        checks.check("Gateway listing omits both rejected installations", all(
            name not in json.dumps(listing) for name in (malformed.name, "qa-online-malformed")
        ))
        await check_marketplace_update(conn, checks, root, installed)
        checks.check("all temporary installs were cleaned up", not list(installed.glob(".aleph-install-*")))
    return checks.verdict()


async def check_marketplace_update(conn, checks, root, installed):
    name = "qa-update-boundary"
    marketplace = root / "qa-update-market"
    metadata = marketplace / ".claude-plugin"
    metadata.mkdir(parents=True)
    (metadata / "marketplace.json").write_text(json.dumps({
        "name": marketplace.name,
        "owner": {"name": "qa"},
        "plugins": [{"name": name, "source": "./package"}],
    }))
    package = marketplace / "package"
    package.mkdir()
    manifest = package / "aleph.plugin.toml"
    original = f'[plugin]\nid = "{name}"\nname = "{name}"\nversion = "1.0.0"\nkind = "static"\n'
    manifest.write_text(original)
    added = await conn.call("plugin.marketplace.add", {"source": str(marketplace)})
    synced = await conn.call("plugin.marketplace.update", {"name": marketplace.name})
    setup = await conn.call("plugin.install", {"source": name, "scope": "user"})
    target = installed / name / manifest.name
    if not checks.check("marketplace fixture installs its original bytes",
                        all("result" in response for response in (added, synced, setup))
                        and target.is_file() and target.read_text() == original,
                        str((added, synced, setup))[:1200]):
        return

    update = {"name": name, "marketplace": marketplace.name, "scope": "user", "force": True}
    manifest.write_text("[plugin\n")
    await conn.call("plugin.marketplace.update", {"name": marketplace.name})
    invalid = await conn.call("plugin.update", update)
    checks.check("invalid marketplace update preserves the installed bytes",
                 "error" in invalid and target.read_text() == original, str(invalid))

    replacement = original.replace('"1.0.0"', '"2.0.0"').replace('"static"', '"wasm"')
    replacement += 'entry = "fixture.wasm"\n'
    manifest.write_text(replacement)
    (package / "fixture.wasm").write_bytes(b"invalid wasm fixture")
    await conn.call("plugin.marketplace.update", {"name": marketplace.name})
    response = await conn.call("plugin.update", update)
    result = response.get("result", {})
    checks.check("marketplace update reports the committed bytes and the runtime error",
                 result.get("ok") is True and result.get("updated") is True
                 and bool(result.get("runtimeError")) and target.read_text() == replacement,
                 str(response))


async def online_install(url, source):
    async with ws_connect(url) as ws:
        conn = Conn(ws)
        await conn.call("connect", {"client_info": {"name": "qa-plugin-install-concurrent"}})
        return await conn.call("plugin.install", {"source": source, "scope": "user"})


if __name__ == "__main__":
    url, root, server, installed = sys.argv[1:]
    sys.exit(asyncio.run(run(url, Path(root), Path(server), Path(installed))))
