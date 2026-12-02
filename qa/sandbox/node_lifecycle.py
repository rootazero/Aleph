"""Run the installed Node's ordinary Bash tool against a local fixture center."""

import argparse
import asyncio
import json
import os
from pathlib import Path
import tempfile
from uuid import uuid4

from websockets.asyncio.server import serve

from release_lifecycle import installed_provider, processes, sha256


HOST = "127.0.0.1"
MARKER = "sandbox-node-native-receipt"


async def case(server, provider, work, enabled):
    async def children():
        rows = await asyncio.to_thread(processes)
        return {pid: row for pid, row in rows.items() if row["parent"] == node.pid}

    async def center(socket):
        try:
            async with asyncio.timeout(30):
                connect = json.loads(await socket.recv())
                assert connect["method"] == "connect", connect
                assert "bash" in {entry["name"] for entry in connect["params"]["commands"]}, connect
                if result.done():
                    verdict = {"status": "deregistered", "reason": "local QA finished"}
                    await socket.send(json.dumps({"jsonrpc": "2.0", "id": connect["id"],
                                                  "result": {"node": verdict}}))
                    return
                assert not await children(), "Node started a Sandbox provider before tool admission"
                await socket.send(json.dumps({"jsonrpc": "2.0", "id": connect["id"],
                                              "result": {"node": {"node_id": identity}}}))
                await socket.send(json.dumps({"jsonrpc": "2.0", "id": "sandbox-bash", "method": "tool.call",
                                              "params": {"tool": "bash", "args": {"cmd": f"echo {MARKER}"}}}))
                tool = json.loads(await socket.recv())
                assert tool.get("id") == "sandbox-bash", tool
                observed = await children()
                result.set_result((tool, observed))
        except Exception as error:
            if not result.done():
                result.set_exception(error)
            else:
                raise

    result = asyncio.get_running_loop().create_future()
    identity = str(uuid4())
    config = work / "config.toml"
    config.write_text(f"[sandbox]\nenabled = {str(enabled).lower()}\n"
                      f"workspace_root = {json.dumps((work / 'workspace').as_posix())}\n", encoding="utf-8")
    env = {**os.environ, "ALEPH_HOME": str(work / "aleph")}
    log_path = work / "node.log"
    async with serve(center, HOST, 0, ping_interval=None) as listener:
        url = f"ws://{HOST}:{listener.sockets[0].getsockname()[1]}"
        with log_path.open("wb") as log:
            node = await asyncio.create_subprocess_exec(
                str(server), "--config", str(config), "node", "--center", url, "--name", "sandbox-native-qa",
                cwd=work, env=env, stdout=log, stderr=log,
            )
            try:
                tool, observed = await asyncio.wait_for(result, timeout=40)
                await asyncio.wait_for(node.wait(), timeout=15)
            finally:
                if node.returncode is None:
                    node.kill()
                    await node.wait()
    log = log_path.read_text(encoding="utf-8", errors="replace")
    assert node.returncode != 0 and "local QA finished" in log, log
    assert not await children(), observed
    if enabled:
        outcome = tool.get("result", {})
        assert outcome.get("success") and MARKER in outcome["stdout"].splitlines(), tool
        assert len(observed) == 1, observed
        image = next(iter(observed.values()))["image"]
        assert image and provider.samefile(image), observed
    else:
        assert "disabled" in json.dumps(tool).lower(), tool
        assert not observed, observed
    return {"node_pid": node.pid, "tool": tool, "provider_processes": observed, "node_log": log}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--receipt", type=Path, required=True)
    args = parser.parse_args()
    server = args.server.resolve(strict=True)
    provider = installed_provider(server)
    args.receipt.parent.mkdir(parents=True, exist_ok=True)
    receipt = {"server_sha256": sha256(server), "provider_sha256": sha256(provider)}
    for key, enabled in (("enabled", True), ("disabled", False)):
        work = Path(tempfile.mkdtemp(prefix=f"sandbox-node-{key}-", dir=args.receipt.parent)).resolve()
        receipt[key] = asyncio.run(case(server, provider, work, enabled))
    args.receipt.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(args.receipt)


if __name__ == "__main__":
    main()
