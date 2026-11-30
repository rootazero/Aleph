"""Run the opt-in Windows Edge overflow QA with disposable Gateway and browser homes."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
from urllib.request import ProxyHandler, build_opener

SCENARIO = Path(__file__).resolve().parent
sys.path.insert(0, str(SCENARIO.parent))
from nsh_panel_gateway import capture_panel_assets, free_port, panel_fixture_config

FIXTURE = "commands::start::panel_overflow_fixture::embedded_panel_ws_overflow_fixture"
open_loopback_url = build_opener(ProxyHandler({})).open


def file_sha256(path):
    with path.open("rb") as data:
        return hashlib.file_digest(data, "sha256").hexdigest()


def next_port(excluded):
    while (port := free_port()) in excluded:
        pass
    return port


def private_environment(root):
    home = root / "home"
    (home / "Roaming").mkdir(parents=True)
    (home / "Local").mkdir()
    profile = root / "aleph"
    profile.mkdir()
    # Only OS and executable lookup settings are needed in the child processes.
    environment = {key: os.environ[key] for key in (
        "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "PATH", "PATHEXT",
        "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "COMMONPROGRAMFILES",
    ) if key in os.environ}
    return environment | {
        "ALEPH_HOME": str(profile), "HOME": str(home), "USERPROFILE": str(home),
        "APPDATA": str(home / "Roaming"), "LOCALAPPDATA": str(home / "Local"),
        "TMPDIR": str(root), "TMP": str(root), "TEMP": str(root),
        "PYTHONDONTWRITEBYTECODE": "1",
    }


def browser_environment(env):
    # Edge's Windows Known Folder lookup needs the host's shell environment.
    # Its explicit user data directory and temporary files stay in the fixture.
    return env | {key: os.environ[key] for key in (
        "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "USERDOMAIN", "USERNAME",
        "USERDOMAIN_ROAMINGPROFILE", "ALLUSERSPROFILE",
        "PUBLIC", "SESSIONNAME",
    ) if key in os.environ}


def wait_ready(origin, children):
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        if any(child.poll() is not None for child in children):
            raise RuntimeError("fixture process exited before health, see logs")
        try:
            with open_loopback_url(origin + "/health", timeout=1) as response:
                if response.status == 200:
                    return
        except OSError:
            time.sleep(0.1)
    raise RuntimeError("fixture Gateway health timeout")


def pair(binary, root, env):
    result = subprocess.run(
        [str(binary), "pair", "--user", "u-owner"], cwd=root, env=env,
        capture_output=True, text=True, timeout=60,
    )
    ticket = re.search(r"aleph-bt-[0-9a-f-]{36}", result.stdout)
    if result.returncode or not ticket:
        raise RuntimeError(f"disposable pairing command failed (exit {result.returncode})")
    return ticket.group()


def stop_child(child, detail):
    name = detail["name"]
    cleanup = detail["cleanup"] = {"actions": [], "errors": []}
    actions, errors = cleanup["actions"], cleanup["errors"]
    try:
        exit_code = child.poll()
        if name == "gateway":
            if exit_code is None:
                try:
                    actions.append("stdin-shutdown")
                    child.stdin.write(b"\n")
                    child.stdin.flush()
                    exit_code = child.wait(timeout=8)
                    if exit_code != 0:
                        errors.append(f"stdin shutdown exited with status {exit_code}")
                except (OSError, ValueError, subprocess.TimeoutExpired) as error:
                    errors.append(f"stdin shutdown failed: {error}")
            else:
                errors.append(f"exited with status {exit_code} before stdin shutdown")
        elif name == "browser":
            if exit_code is not None and exit_code != 0:
                errors.append(f"Edge driver exited with status {exit_code}")
            elif exit_code is None:
                errors.append("Edge driver did not exit after browser cleanup")
                try:
                    actions.append("taskkill-tree")
                    result = subprocess.run(["taskkill", "/F", "/T", "/PID", str(child.pid)],
                                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                            timeout=8, check=False)
                    if result.returncode != 0:
                        errors.append(f"taskkill tree exited with status {result.returncode}")
                except (OSError, subprocess.TimeoutExpired) as error:
                    errors.append(f"taskkill tree failed: {error}")
        if child.poll() is None:
            try:
                actions.append("terminate")
                child.terminate()
            except OSError as error:
                errors.append(f"terminate failed: {error}")
            try:
                child.wait(timeout=8)
            except (OSError, subprocess.TimeoutExpired) as error:
                errors.append(f"wait after termination failed: {error}")
    finally:
        try:
            if child.stdin is not None:
                child.stdin.close()
        except (OSError, ValueError) as error:
            errors.append(f"closing stdin failed: {error}")
        detail["exit"] = child.poll()
        if detail["exit"] is None:
            errors.append("process still running after cleanup")


def stop_children(children, receipt):
    for child, detail in reversed(list(zip(children, receipt["processes"]))):
        try:
            stop_child(child, detail)
        except Exception as error:
            detail["cleanup"]["errors"].append(f"unexpected cleanup failure: {type(error).__name__}: {error}")
    return [f"{detail['name']} (PID {detail['pid']}): {error}"
            for detail in receipt["processes"] for error in detail["cleanup"]["errors"]]


def record_edge_exit(out, receipt):
    try:
        edge = json.loads((out / "edge-process.json").read_text(encoding="utf-8"))
        receipt["edge_process"] = edge
        if (type(edge["pid"]) is not int or edge["pid"] <= 0 or type(edge["exit"]) is not int
                or edge["exit"] != 0 or edge["signal"] is not None
                or edge["actions"] != ["cdp-browser-close"] or edge["errors"] != []):
            return [f"Edge process did not exit cleanly: {edge}"]
    except (OSError, ValueError, KeyError, TypeError) as error:
        return [f"Edge process cleanup evidence unavailable: {error}"]
    return []


def run(args, node, out):
    port = next_port({18790})
    provider_port = next_port({18790, port})
    origin = f"http://127.0.0.1:{port}"
    receipt = {
        "origin": origin, "provider_origin": f"http://127.0.0.1:{provider_port}",
        "fixture": str(args.fixture), "fixture_sha256": file_sha256(args.fixture),
        "pair_binary": str(args.pair_binary), "pair_binary_sha256": file_sha256(args.pair_binary),
        "dist": str(args.dist), "processes": [], "status": "failed",
    }
    children = []
    try:
        with tempfile.TemporaryDirectory(prefix="aleph-panel-overflow-") as directory:
            root = Path(directory).resolve()
            try:
                env = private_environment(root)
                control = root / "control"
                control.mkdir()
                env |= {"ALEPH_QA_OVERFLOW_CONTROL": str(control), "ALEPH_QA_OVERFLOW_PORT": str(port)}
                (root / "aleph" / "config.toml").write_text(
                    panel_fixture_config(port, provider_port, mid_turn_steering=False, ping_interval_secs=1),
                    encoding="utf-8",
                )
                for name, command in [
                    ("provider", [sys.executable, str(SCENARIO / "held_provider.py"),
                                  "--port", str(provider_port), "--out", str(out)]),
                    ("gateway", [str(args.fixture), "--ignored", "--exact", FIXTURE, "--nocapture"]),
                ]:
                    with (out / f"{name}.log").open("wb") as log:
                        child = subprocess.Popen(
                            command, cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT,
                            stdin=subprocess.PIPE if name == "gateway" else subprocess.DEVNULL,
                        )
                    children.append(child)
                    receipt["processes"].append({"name": name, "pid": child.pid, "argv": command})
                wait_ready(origin, children)
                receipt["served_assets"] = capture_panel_assets(origin + "/", open_url=open_loopback_url)
                receipt["dist_assets"] = {asset: file_sha256(args.dist / asset) for asset in receipt["served_assets"]}
                for asset, details in receipt["served_assets"].items():
                    if details["sha256"] != receipt["dist_assets"][asset]:
                        raise RuntimeError(f"served asset differs from candidate dist ({asset})")
                browser_env = browser_environment(env) | {
                    "QA_ORIGIN": origin, "QA_OUT": str(out), "QA_CONTROL": str(control),
                    "QA_NODE_MODULES": str(args.node_modules), "QA_WASM_SHA256": receipt["dist_assets"]["aleph_panel_bg.wasm"],
                    "QA_PANEL_TICKET": pair(args.pair_binary, root, env),
                    "QA_CORE_TICKET": pair(args.pair_binary, root, env),
                    "QA_CORE_AFTER_TICKET": pair(args.pair_binary, root, env),
                }
                browser_command = [node, str(SCENARIO / "edge_recovery.cjs")]
                with (out / "browser.log").open("wb") as log:
                    browser = subprocess.Popen(
                        browser_command, cwd=root, env=browser_env, stdout=log, stderr=subprocess.STDOUT,
                        stdin=subprocess.DEVNULL,
                    )
                children.append(browser)
                receipt["processes"].append({"name": "browser", "pid": browser.pid, "argv": browser_command})
                receipt["browser_exit"] = browser.wait(timeout=155)
                if receipt["browser_exit"]:
                    raise RuntimeError("Edge scenario failed, see browser.log")
            finally:
                receipt["cleanup_errors"] = stop_children(children, receipt)
                if any(detail["name"] == "browser" for detail in receipt["processes"]):
                    receipt["cleanup_errors"].extend(record_edge_exit(out, receipt))
                receipt["triggered"] = (root / "control" / "overflow.trigger").exists()
        if receipt["cleanup_errors"]:
            raise RuntimeError("QA process cleanup failed: " + "; ".join(receipt["cleanup_errors"]))
        receipt["status"] = "passed"
    except BaseException as error:
        receipt["error"] = f"{type(error).__name__}: {error}"
        raise
    finally:
        (out / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture", required=True, type=Path)
    parser.add_argument("--pair-binary", required=True, type=Path)
    parser.add_argument("--dist", required=True, type=Path)
    parser.add_argument("--node-modules", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path, help="New directory for QA evidence")
    args = parser.parse_args()
    if sys.platform != "win32":
        parser.error("Windows Edge is required")
    node = shutil.which("node")
    if not node:
        parser.error("node is required")
    for name, path in vars(args).items():
        setattr(args, name, path.resolve())
    for file in (args.fixture, args.pair_binary, args.dist / "aleph_panel_bg.wasm",
                 args.node_modules / "playwright-core" / "package.json", args.node_modules / "ws" / "package.json"):
        if not file.is_file():
            parser.error(f"missing input {file}")
    args.out.mkdir(parents=True, exist_ok=False)
    run(args, node, args.out)
    print(f"Edge overflow QA passed. Evidence written to {args.out}")


if __name__ == "__main__":
    main()
