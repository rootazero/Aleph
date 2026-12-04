#!/usr/bin/env python3
"""Drive native package approval through the real Gateway."""

import asyncio
import json
import sys
from pathlib import Path

from drive_command import Conn

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "browser_managed"))
from qa_rpc import Ledger, ws_connect  # noqa: E402

NAME = "qa-native-approval"
SELECTOR = f"g:{NAME}"


async def run(url, root, installed):
    checks = Ledger()
    market = root / "native-market"
    package = market / "package"
    package.mkdir(parents=True)
    (market / ".claude-plugin").mkdir()
    (market / ".claude-plugin/marketplace.json").write_text(json.dumps({
        "name": market.name, "owner": {"name": "qa"},
        "plugins": [{"name": NAME, "source": "./package"}],
    }))
    (package / "package.json").write_text(json.dumps({
        "name": NAME, "version": "1.0.0", "type": "module",
        "pi": {"extensions": ["./entry.mjs"]},
        "alephNative": {"host": "pi", "entry": "entry.mjs", "commands": ["qa-native-approval"]},
    }))
    original = "export const value = 'original';\n"
    dependency = package / "dependency.mjs"
    dependency.write_text(original)
    (package / "entry.mjs").write_text('''import { value } from './dependency.mjs';
export default function (pi) {
    pi.registerCommand('qa-native-approval', {
        handler: async (_args, ctx) => ctx.ui.notify(value, 'info')
    });
}
''')

    async with ws_connect(url) as ws:
        conn = Conn(ws)
        await conn.call("connect", {"client_type": "panel"})
        responses = [await conn.call("plugin.marketplace.add", {"source": str(market)}),
                     await conn.call("plugin.marketplace.update", {"name": market.name}),
                     await conn.call("plugin.install", {"source": NAME, "scope": "user"})]
        if not checks.check("native-only package can install as a declaration",
                            all("result" in response for response in responses), str(responses)):
            return checks.verdict()
        unpaired = await conn.call("plugins.enable", {"selector": SELECTOR, "nativeDigest": "0" * 64})
        checks.check("unpaired connection cannot grant native execution",
                     "authenticated operator" in unpaired.get("error", {}).get("message", ""))
        ticket = (await conn.call("gateway.ticket.create", {"user_id": "u-owner"})).get("result", {}).get("ticket")
        if not checks.check("Core issues an owner-bound ticket", bool(ticket)):
            return checks.verdict()

    async with ws_connect(url) as ws:
        conn = Conn(ws)
        paired = await conn.call("connect", {"client_type": "panel", "bootstrap_ticket": ticket,
                                 "device_id": "plugin-native-qa", "device_name": "Plugin Native QA"})
        if not checks.check("Core verifies the operator device", bool(paired.get("result", {}).get("device_token"))):
            return checks.verdict()

        async def preview():
            response = await conn.call("plugins.list", {"nativePreview": SELECTOR})
            return response.get("result", {}).get("nativePreview", {}), response.get("error")

        prepared, error = await preview()
        digest = prepared.get("digest", "")
        if not checks.check("exact instance preview fingerprints the prepared native package",
                            len(digest) == 64 and prepared.get("declaration", {}).get("entry") == "entry.mjs",
                            str(error)):
            return checks.verdict()
        static = await conn.call("plugins.enable", {"selector": SELECTOR})
        prepared, _ = await preview()
        checks.check("ordinary enable grants no native approval",
                     "result" in static and prepared.get("approved") is False)
        stale = await conn.call("plugins.enable", {"selector": SELECTOR, "nativeDigest": "0" * 64})
        checks.check("explicit approval rejects a stale digest", "error" in stale)
        approved = await conn.call("plugins.enable", {"selector": SELECTOR, "nativeDigest": digest})
        prepared, _ = await preview()
        checks.check("operator grants the exact prepared package", "result" in approved and prepared.get("approved") is True,
                     str(approved.get("error", "")))

        dependency.write_text("export const value = 'changed';\n")
        synced = await conn.call("plugin.marketplace.update", {"name": market.name})
        update = {"name": NAME, "selector": SELECTOR, "marketplace": market.name, "scope": "user", "force": True}
        rejected = await conn.call("plugin.update", update)
        target = installed / NAME / dependency.name
        checks.check("changed native update preserves the incumbent while approved",
                     "result" in synced and "error" in rejected and target.read_text() == original,
                     str(rejected))
        off = await conn.call("plugins.disable", {"selector": SELECTOR})
        changed = await conn.call("plugin.update", update)
        prepared, _ = await preview()
        checks.check("disable withdraws approval and admits the disk update",
                     "result" in off and "result" in changed and prepared.get("approved") is False
                     and prepared.get("digest") != digest and target.read_text() == dependency.read_text(),
                     str(changed))
    return checks.verdict()


if __name__ == "__main__":
    sys.exit(asyncio.run(run(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]))))
