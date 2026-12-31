"""Measure Gateway readiness and check passive Sandbox Capability discovery."""

import argparse
import asyncio
import json
import os
from pathlib import Path
from statistics import median
import sys
import tempfile
import time

from release_lifecycle import processes, sha256

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "memory"))
from graph_provider_lifecycle import Gateway, HOST, Model, configure, connect, process_table, socket_port


RESOURCE = "aleph/resources/sandbox"


def configure_shell(root, port, model_port):
    config, env = configure(root, port, model_port)
    # Runtime discovery must not start a toolchain download in a disposable HOME.
    env["RUSTUP_AUTO_INSTALL"] = "0"
    if os.name == "nt":
        # Expand protected credential paths inside the disposable profile.
        for name, leaf in (("APPDATA", "Roaming"), ("LOCALAPPDATA", "Local")):
            directory = Path(env["USERPROFILE"]) / "AppData" / leaf
            directory.mkdir(parents=True, exist_ok=True)
            env[name] = str(directory)
    else:
        env["PATH"] = "/bin:/usr/bin:/usr/sbin:/sbin"
    return config, env


async def discover(rpc):
    reply = await rpc.result("capabilities.describe", {"namespace": "aleph/resources"})
    return next((entry["descriptor"]["provider_status"] for entry in reply["capabilities"]
                 if entry["descriptor"]["id"] == RESOURCE), None)


async def assert_cold(rpc, pid, expected):
    status = await discover(rpc)
    assert status is not None and status["state"] == expected, status
    assert status["active_revision"] is None and "native" not in status, status
    if os.name == "nt":
        table = await asyncio.to_thread(process_table)
        assert pid in table, f"Core PID {pid} missing from process snapshot"
        for child, (parent, name, _, _) in table.items():
            if parent == pid and name.casefold() == "aleph-sandbox-provider.exe":
                raise AssertionError(f"Core PID {pid} started {name} (PID {child}) during {expected}")
    else:
        assert all(evidence["parent"] != pid for evidence in (await asyncio.to_thread(processes)).values()), status
    return status


async def probe(server, root, baseline):
    model = Model()
    async with await asyncio.start_server(model.handle, HOST, 0) as model_server:
        port = socket_port()
        config, env = configure(root, port, model_server.sockets[0].getsockname()[1])
        with config.open("a", encoding="utf-8") as file:
            file.write("\n[sandbox]\nenabled = true\n")
        with (root / "gateway.log").open("wb") as log:
            started = time.monotonic()
            process = await asyncio.create_subprocess_exec(
                str(server), "--port", str(port), "start", cwd=root, env=env, stdout=log, stderr=log,
            )
            try:
                async with await connect(process, port) as socket:
                    rpc = Gateway(socket)
                    await rpc.result("connect", {"client_type": "cli"})
                    ready_ms = round((time.monotonic() - started) * 1000)
                    table = await asyncio.to_thread(process_table)
                    states = []
                    patches = []
                    if not baseline:
                        states.append(await assert_cold(rpc, process.pid, "Cold"))
                        states.append(await assert_cold(rpc, process.pid, "Cold"))
                        assert states[0]["generation"] == states[1]["generation"], states
                        for enabled, expected in ((False, "Disabled"), (True, "Cold")):
                            reply = await rpc.result("config.patch", {
                                "path": "sandbox", "patch": {"enabled": enabled},
                                "health_check": False, "dry_run": False,
                            })
                            assert reply["success"] and "sandbox" in reply.get("live_applied", []), reply
                            patches.append(reply)
                            states.append(await assert_cold(rpc, process.pid, expected))
                            assert states[-1]["selected_enabled"] == enabled, states[-1]
                    await rpc.result("daemon.shutdown")
                assert await asyncio.wait_for(process.wait(), timeout=20) == 0
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()
    return {"core_pid": process.pid, "ready_ms": ready_ms, "core_rss_kib": table[process.pid][2],
            "sandbox": states, "config_patches": patches, "gateway_log": str(root / "gateway.log")}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--work-root", type=Path, required=True)
    parser.add_argument("--receipt", type=Path, required=True)
    parser.add_argument("--samples", type=int, default=3)
    args = parser.parse_args()
    if args.samples < 1 or not (args.baseline or args.candidate):
        parser.error("supply a server executable and a positive sample count")
    args.work_root.mkdir(parents=True, exist_ok=True)
    args.receipt.parent.mkdir(parents=True, exist_ok=True)
    servers = {label: path.resolve(strict=True) for label, path in
               (("baseline", args.baseline), ("candidate", args.candidate)) if path is not None}
    receipt = {label: {"server": str(server), "sha256": sha256(server), "measurements": []}
               for label, server in servers.items()}
    for sample in range(args.samples):
        # Alternate the order to reduce systematic effects from caches and warmup.
        labels = list(servers) if sample % 2 == 0 else list(reversed(servers))
        for label in labels:
            run = Path(tempfile.mkdtemp(prefix=f"{label}-", dir=args.work_root)).resolve()
            measurement = asyncio.run(probe(servers[label], run, label == "baseline"))
            measurements = receipt[label]["measurements"]
            measurements.append(measurement)
            receipt[label]["median_ready_ms"] = median(sample["ready_ms"] for sample in measurements)
            receipt[label]["median_core_rss_kib"] = median(sample["core_rss_kib"] for sample in measurements)
            args.receipt.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(args.receipt)


if __name__ == "__main__":
    main()
