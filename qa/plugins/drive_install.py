#!/usr/bin/env python3
"""Check direct installs through the offline server command and Gateway RPC."""

import asyncio
import base64
import json
import os
import subprocess
import sys
from pathlib import Path
from zipfile import ZipFile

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


async def run(url, root, server, cli, installed):
    checks = Ledger()
    archive = check_cli_scope(url, root, server, cli, installed, checks)
    await check_project_zip_scope(url, archive, root, installed, checks)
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


def check_cli_scope(url, root, server, cli, installed, checks):
    for scope in ("project", "local", "invalid"):
        name = f"qa-offline-{scope}"
        source = make_repository(root, name, json.dumps({"name": name}))
        response = subprocess.run([server, "plugin", "install", source, "--scope", scope],
                                  capture_output=True, text=True, timeout=20)
        checks.check(f"offline Git refuses scope {scope} before publication",
                     response.returncode != 0 and not (installed / name).exists(), response.stderr.strip())

    archive = root / "scope.zip"
    name = "qa-archive-scope"
    with ZipFile(archive, "w") as bundle:
        bundle.writestr(f'{name}/.claude-plugin/plugin.json', json.dumps({"name": name, "version": "1.0.0"}))
    mock_bin = root / "bin"
    mock_bin.mkdir()
    curl = mock_bin / "curl"
    curl.write_text('''#!/bin/sh
case "$2" in
    -H) printf '%s\\n' '{"assets":[{"name":"fixture.zip","browser_download_url":"https://example.invalid/fixture.zip"}]}' ;;
    -o) cp "$QA_ARCHIVE" "$3" ;;
    *) exit 1 ;;
esac
''')
    curl.chmod(0o700)
    env = dict(os.environ, PATH=f'{mock_bin}{os.pathsep}{os.environ["PATH"]}', QA_ARCHIVE=str(archive))
    user_destination = installed / name
    for source in (str(archive), "github:fixture/release"):
        for scope in ("project", "local"):
            response = subprocess.run([cli, "--server", url, "plugin", "install", source, "--scope", scope],
                                      env=env, capture_output=True, text=True, timeout=20)
            checks.check(f"{Path(source).name} refuses {scope} without project authority",
                         response.returncode != 0 and "project" in response.stderr.lower()
                         and not user_destination.exists(), (response.stdout + response.stderr).strip())
    response = subprocess.run([cli, "--server", url, "plugin", "install", archive],
                              capture_output=True, text=True, timeout=20)
    checks.check("ZIP with default user scope publishes to the user root",
                 response.returncode == 0 and user_destination.is_dir(), (response.stdout + response.stderr).strip())
    return archive


async def check_project_zip_scope(url, archive, root, installed, checks):
    workspace = root / "workspace"
    workspace.mkdir()
    async with ws_connect(url) as ws:
        conn = Conn(ws)
        await conn.call("connect", {"client_type": "panel"})
        made = await conn.call("gateway.ticket.create", {"user_id": "u-owner"})
        ticket = made.get("result", {}).get("ticket")
        if not checks.check("Gateway issues a ticket bound to the fixture owner", bool(ticket)):
            return

    async with ws_connect(url) as ws:
        conn = Conn(ws)
        hello = await conn.call("connect", {
            "client_type": "panel", "bootstrap_ticket": ticket,
            "device_id": "plugin-install-qa", "device_name": "Plugin Install QA",
        })
        if not checks.check("Gateway verifies the fixture device", bool(hello.get("result", {}).get("device_token"))):
            return
        added = await conn.call("projects.add", {"path": str(workspace)})
        project_id = added.get("result", {}).get("project", {}).get("id")
        if not checks.check("Verified device registers the project root", bool(project_id), str(added)):
            return
        selected = await conn.call("panel.project.select", {"project_id": project_id})
        if not checks.check("Verified device selects the registered project", "result" in selected, str(selected)):
            return

        user_manifest = installed / "qa-archive-scope" / ".claude-plugin/plugin.json"
        with ZipFile(archive) as bundle:
            original = bundle.read("qa-archive-scope/.claude-plugin/plugin.json")
        data = base64.b64encode(archive.read_bytes()).decode()
        response = await conn.call("plugins.installFromZip", {"data": data, "scope": "project"})
        project_manifest = workspace / ".aleph/plugins/qa-archive-scope/.claude-plugin/plugin.json"
        checks.check("identical ZIP publishes into the verified project without changing the user copy",
                     "result" in response and project_manifest.is_file() and project_manifest.read_bytes() == original
                     and user_manifest.is_file() and user_manifest.read_bytes() == original, str(response))
        checks.check("project ZIP leaves the project-local root untouched", not (workspace / ".aleph/plugins.local").exists())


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
    url, root, server, cli, installed = sys.argv[1:]
    sys.exit(asyncio.run(run(url, Path(root), Path(server), Path(cli), Path(installed))))
