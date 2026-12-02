"""Exercise sandbox-debug against an installed, verified Sandbox provider."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time


MARKER = "sandbox-provider-native-receipt"


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def processes():
    if sys.platform == "win32":
        query = (
            "$ErrorActionPreference='Stop'; "
            "$providers = @(Get-CimInstance Win32_Process -Filter \"Name = 'aleph-sandbox-provider.exe'\" | "
            "Select-Object ProcessId,ParentProcessId,ExecutablePath,CommandLine); "
            "foreach ($provider in $providers) { "
            "if (!$provider.ExecutablePath) { "
            "$provider.ExecutablePath = (Get-Process -Id $provider.ProcessId -ErrorAction SilentlyContinue).Path "
            "} }; ConvertTo-Json -InputObject $providers -Compress"
        )
        stdout = subprocess.check_output(
            ["pwsh", "-NoProfile", "-Command", query], text=True, timeout=8,
        )
        return {
            row["ProcessId"]: {"parent": row["ParentProcessId"], "image": row["ExecutablePath"],
                               "command": row["CommandLine"]}
            for row in json.loads(stdout or "[]")
        }
    stdout = subprocess.check_output(["ps", "-axww", "-o", "pid=,ppid=,command="], text=True, timeout=8)
    children = {}
    for line in stdout.splitlines():
        fields = line.split(maxsplit=2)
        if len(fields) != 3:
            continue
        pid, parent, command = fields
        match = re.fullmatch(r"((?:.*/)?aleph-sandbox-provider) serve [0-9]+(?: [0-9]+)?", command)
        if match:
            children[int(pid)] = {"parent": int(parent), "image": match[1], "command": command}
    return children


def shell_command(hold_seconds=5):
    if sys.platform == "win32":
        # Keep the command alive for process observation using loopback traffic only.
        ping = Path(os.environ["SystemRoot"]) / "System32" / "PING.EXE"
        ping_command = subprocess.list2cmdline([str(ping)])
        return [os.environ["COMSPEC"], "/D", "/C",
                f"{ping_command} -n {hold_seconds + 1} 127.0.0.1 >nul & echo {MARKER}"]
    return ["/bin/sh", "-c", f"sleep {hold_seconds}; printf '%s\\n' {MARKER}"]


def installed_provider(server):
    root = server.parent
    if root.name == "MacOS" and root.parent.name == "Contents":
        root = root.parent / "Resources"
    root = root / "aleph-providers" / "sandbox"
    revision = (root / "default-revision").read_text(encoding="utf-8").strip()
    if not re.fullmatch(r"(?:[0-9]+\.[0-9]+\.[0-9]+|dev-[0-9a-f]{64}|bundled)", revision):
        raise ValueError(f"Invalid Sandbox provider revision at {root}")
    return root / revision / f"aleph-sandbox-provider{server.suffix}"


def run_case(server, work, name, enabled, options, *, terminate=None, provider=None):
    config = work / f"{name}.toml"
    config.write_text(f"[sandbox]\nenabled = {str(enabled).lower()}\n", encoding="utf-8")
    env = {**os.environ, "ALEPH_HOME": str(work / "aleph")}
    command = [str(server), "--config", str(config), "sandbox-debug", *options]
    stdout_path = work / f"{name}.stdout"
    stderr_path = work / f"{name}.stderr"
    before = processes()
    owned = {}
    native_launchers = set()
    terminated = False
    started = time.monotonic()
    with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
        with subprocess.Popen(command, cwd=work, env=env, stdout=stdout, stderr=stderr) as core:
            try:
                while core.poll() is None:
                    sample = processes()
                    for pid, evidence in sample.items():
                        if evidence["parent"] == core.pid and pid not in before:
                            if pid not in owned or evidence["image"]:
                                owned[pid] = evidence
                    if terminate and sys.platform == "win32":
                        native_launchers.update(pid for pid, item in sample.items()
                                                if item["parent"] in owned and "sandbox-init-windows"
                                                in (item["command"] or ""))
                    if terminate and not terminated and (sys.platform != "win32" or native_launchers):
                        provider_pid = next((pid for pid, item in owned.items()
                                             if pid in sample and item["image"]
                                             and provider.samefile(item["image"])), None)
                        if provider_pid is not None and core.poll() is None:
                            if terminate == "core":
                                core.kill()
                            else:
                                os.kill(provider_pid, signal.SIGTERM)
                            terminated = True
                    if time.monotonic() - started > 30:
                        raise TimeoutError(f"{name}: sandbox-debug exceeded 30 seconds")
                    if core.poll() is None:
                        time.sleep(0.05)
            finally:
                if core.poll() is None:
                    core.kill()
                    core.wait(timeout=5)
    after = processes()
    observed_pids = owned.keys() | native_launchers
    if terminated:
        deadline = time.monotonic() + 8
        while observed_pids & after.keys() and time.monotonic() < deadline:
            time.sleep(0.1)
            after = processes()
    return {
        "core_pid": core.pid,
        "terminated": terminate if terminated else None,
        "provider_processes": [{"pid": pid, **owned[pid]} for pid in sorted(owned)],
        "native_launcher_pids": sorted(native_launchers),
        "remaining_provider_pids": sorted(observed_pids & after.keys()),
        "elapsed_seconds_including_observation": round(time.monotonic() - started, 3),
        "exit": core.returncode,
        "stdout": stdout_path.read_text(encoding="utf-8", errors="replace"),
        "stderr": stderr_path.read_text(encoding="utf-8", errors="replace"),
    }


def validate(receipt, provider):
    cold = receipt["summary"]
    assert cold["exit"] == 0 and not cold["provider_processes"], cold
    if "native" in receipt:
        native = receipt["native"]
        assert native["exit"] == 0 and f"\n{MARKER}\n" in native["stdout"].replace("\r\n", "\n"), native
        children = native["provider_processes"]
        assert len(children) == 1 and not native["remaining_provider_pids"], native
        assert children[0]["image"] and provider.samefile(children[0]["image"]), children
        disabled = receipt["disabled"]
        assert disabled["exit"] != 0 and "disabled" in disabled["stderr"].lower(), disabled
        assert not disabled["provider_processes"], disabled
    for target in ("core", "provider"):
        if f"{target}_crash" not in receipt:
            continue
        crash = receipt[f"{target}_crash"]
        assert crash["terminated"] == target and crash["exit"] != 0, crash
        if target == "provider":
            assert MARKER not in crash["stdout"].splitlines(), crash
            assert "sandbox provider connection closed" in crash["stderr"], crash
        if receipt["platform"] == "win32":
            assert crash["native_launcher_pids"], crash
        children = crash["provider_processes"]
        assert len(children) == 1 and not crash["remaining_provider_pids"], crash
        assert children[0]["image"] and provider.samefile(children[0]["image"]), children


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--receipt", type=Path, required=True)
    parser.add_argument("--native", action="store_true", help="also execute and observe the local platform sandbox")
    parser.add_argument("--crash-core", action="store_true", help="terminate the fixture Core and observe provider exit")
    parser.add_argument("--crash-provider", action="store_true", help="terminate the fixture provider and observe cleanup")
    args = parser.parse_args()
    if (args.crash_core or args.crash_provider) and not args.native:
        parser.error("crash probes require --native")
    if args.crash_provider and sys.platform != "win32":
        parser.error("--crash-provider currently checks Windows Job cleanup")
    server = args.server.resolve(strict=True)
    provider = installed_provider(server)
    receipt = {
        "platform": sys.platform,
        "server_sha256": sha256(server),
        "provider_sha256": sha256(provider),
    }
    manifest = json.loads((provider.parent / "manifest.json").read_text(encoding="utf-8"))
    assert manifest["sha256"] == receipt["provider_sha256"], manifest
    receipt["provider_manifest"] = manifest
    receipt["provider_path"] = str(provider)
    args.receipt.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="aleph-sandbox-lifecycle-", dir=args.receipt.parent) as temp:
        work = Path(temp).resolve()
        receipt["summary"] = run_case(server, work, "summary", True, ["--show-summary"])
        if args.native:
            options = ["--network", "all", "--", *shell_command()]
            receipt["native"] = run_case(server, work, "native", True, options)
            receipt["disabled"] = run_case(server, work, "disabled", False, options)
        for target, enabled in (("core", args.crash_core), ("provider", args.crash_provider)):
            if enabled:
                options = ["--network", "all", "--", *shell_command(hold_seconds=15)]
                receipt[f"{target}_crash"] = run_case(
                    server, work, f"{target}-crash", True, options, terminate=target, provider=provider,
                )
    args.receipt.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    validate(receipt, provider)
    print(args.receipt)


if __name__ == "__main__":
    main()
