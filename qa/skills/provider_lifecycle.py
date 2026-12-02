#!/usr/bin/env python3
"""Run the Linux Skills lifecycle and paired Gateway memory comparison."""

import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import signal
import statistics
import sys
import tempfile
import time

QA = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(QA / "memory"))
sys.path.insert(0, str(QA / "channels"))
from graph_provider_lifecycle import Gateway, connect
from webhook_provider_lifecycle import Fixtures, HOST, socket_port

MARKER = "SkillsCapabilityQaMarker"
TARGET = "skills.provider"
COMPANION = "aleph-skills-provider"


def configure(root, port, model_port, count):
    home = root / "home"
    aleph = home / ".aleph"
    config = aleph / "config.toml"
    workspace = root / "workspace"
    workspace.mkdir()
    for index in range(count):
        skill_id = "skills-qa" if index == 0 else f"zz-skills-qa-{index:04}"
        directory = aleph / "skills" / skill_id
        directory.mkdir(parents=True)
        description = MARKER if index == 0 else f"QA fixture skill {index}"
        (directory / "SKILL.md").write_text(
            f"---\nname: {skill_id}\ndescription: {description}\n---\n\n"
            + "Synthetic skill instructions for memory measurement.\n" * 30,
            encoding="utf-8",
        )
        if index == 0:
            (directory / "reference.md").write_text("SKILLS_QA_LEASED_RESOURCE\n", encoding="utf-8")
    config.write_text(f'''[gateway]
host = "{HOST}"
port = {port}
[general]
default_provider = "qa-local"
[providers.qa-local]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://{HOST}:{model_port}"
api_key = "local-fixture"
models = ["qa-model"]
[agents.defaults]
workspace_root = {json.dumps(str(workspace))}
[[agents.list]]
id = "main"
name = "Skills QA"
default = true
model = "qa-model"
provider = "qa-local"
[execution]
prompt_mode = "full"
''' + "".join(f"\n[{section}]\nenabled = false\n"
              for section in ("cron", "heartbeat", "mcp", "acp", "evolution", "memory", "strategy")),
                      encoding="utf-8")
    env = {key: os.environ[key] for key in ("PATH", "TMPDIR") if key in os.environ}
    env.update(HOME=str(home), ALEPH_HOME=str(aleph), XDG_CONFIG_HOME=str(home / ".config"),
               XDG_DATA_HOME=str(home / ".local/share"), XDG_CACHE_HOME=str(home / ".cache"),
               RUST_LOG="info", NO_PROXY="localhost,127.0.0.1")
    for variable, default in (("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")):
        existing = Path(os.environ.get(variable, Path.home() / default))
        if existing.is_dir():
            env[variable] = str(existing)
    return env


def stage(root, binary, revision):
    base = root / "aleph-providers" / "skills"
    install = base / revision
    install.mkdir(parents=True)
    path = install / COMPANION
    shutil.copy2(binary, path)
    digest = hashlib.file_digest(path.open("rb"), "sha256").hexdigest()
    (install / "manifest.json").write_text(json.dumps({
        "revision": revision, "platform": f"linux-{platform.machine()}",
        "protocol": 1, "sha256": digest,
    }), encoding="utf-8")
    if revision == "qa-v1":
        (base / "default-revision").write_text(revision + "\n", encoding="utf-8")


def descendants(pid):
    children = set()
    tasks = Path(f"/proc/{pid}/task")
    for task in tasks.iterdir():
        try:
            children.update(int(child) for child in (task / "children").read_text().split())
        except FileNotFoundError:
            continue
    for child in sorted(children):
        yield child
        try:
            yield from descendants(child)
        except FileNotFoundError:
            continue


def skill_children(pid):
    children = []
    for child in descendants(pid):
        try:
            if Path(os.readlink(f"/proc/{child}/exe")).name == COMPANION:
                children.append(child)
        except FileNotFoundError:
            continue
    return children


def memory(pid):
    keys = {"Pss", "Pss_Anon", "Pss_File", "Rss"}
    values = {}
    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in keys:
            values[key] = int(value.split()[0])
    return values


async def sample(pid):
    snapshots = []
    observed_children = set()
    for _ in range(5):
        gateway = memory(pid)
        total = gateway.copy()
        for child in descendants(pid):
            try:
                executable = Path(os.readlink(f"/proc/{child}/exe")).name
                child_memory = memory(child)
            except (FileNotFoundError, ProcessLookupError):
                continue
            observed_children.add(executable)
            for key, value in child_memory.items():
                total[key] += value
        snapshots.append({"gateway": gateway, "tree": total})
        await asyncio.sleep(0.1)
    rollup = {kind: {key: {"median": statistics.median(row[kind][key] for row in snapshots),
                           "min": min(row[kind][key] for row in snapshots),
                           "max": max(row[kind][key] for row in snapshots)}
                     for key in snapshots[0][kind]} for kind in snapshots[0]}
    rollup["children"] = sorted(observed_children)
    return rollup


async def wait_until(predicate, timeout=20):
    async with asyncio.timeout(timeout):
        while not predicate():
            await asyncio.sleep(0.01)


async def chat(rpc, fixture, message, expected, *, project=None, marker=MARKER):
    start = time.monotonic()
    params = {"message": message, "channel": f"gui:skills-qa-{len(fixture.turns)}"}
    if project is not None:
        params["project_root"] = str(project)
    count = len(fixture.turns)
    await rpc.result("chat.send", params)
    observed = None

    def received_turn():
        nonlocal observed
        observed = next((request for request in fixture.turns[count:]
                         if any(row.get("role") == "user" and message in str(row.get("content"))
                                for row in request.get("messages", []))), None)
        return observed is not None

    await wait_until(received_turn)
    assert (marker in json.dumps(observed)) == expected, (message, json.dumps(observed)[:1500])
    return round((time.monotonic() - start) * 1000, 2), observed


async def patch(rpc, **changes):
    return await rpc.result("config.patch", {"path": TARGET, "patch": changes,
                                             "health_check": False, "dry_run": False})


async def measure(root, gateway, companion, count, lifecycle, *, after_runtime_probes=False):
    root.mkdir()
    server = root / "aleph-server"
    shutil.copy2(gateway, server)
    if companion:
        stage(root, companion, "qa-v1")
        stage(root, companion, "qa-v2")
    fixture = Fixtures()
    async with await asyncio.start_server(fixture.handle, HOST, 0) as model:
        port = socket_port()
        env = configure(root, port, model.sockets[0].getsockname()[1], count)
        markdown_tool = "qa-markdown-cli"
        if companion and lifecycle:
            skills = root / "home/.aleph/skills"
            for skill_id, description, policy in (
                ("qa-user-only", "SKILLS_QA_USER_ONLY_932C", "disable-model-invocation: true"),
                ("qa-model-only", "SKILLS_QA_MODEL_ONLY_932C", "user-invocable: false"),
            ):
                directory = skills / skill_id
                directory.mkdir()
                (directory / "SKILL.md").write_text(
                    f"---\nname: {skill_id}\ndescription: {description}\n{policy}\n---\n"
                    "This fixture exercises Skill invocation policy.\n",
                    encoding="utf-8",
                )
            directory = skills / markdown_tool
            directory.mkdir()
            (directory / "SKILL.md").write_text(
                f"---\nname: {markdown_tool}\ndescription: QA Markdown CLI declaration\n"
                "metadata:\n  requires:\n    bins: [echo]\n  aleph: {}\n---\n"
                "Run echo with the requested fixture message.\n",
                encoding="utf-8",
            )
        with (root / "gateway.log").open("wb") as log:
            started = time.monotonic()
            process = await asyncio.create_subprocess_exec(
                str(server), "--port", str(port), "--bundled-content-only", "start",
                cwd=root, env=env, stdout=log, stderr=log,
            )
            try:
                async with await connect(process, port) as ws:
                    rpc = Gateway(ws)
                    await rpc.result("connect", {"client_type": "cli"})
                    result = {"ready_ms": round((time.monotonic() - started) * 1000, 2)}
                    if after_runtime_probes:
                        # The fresh fixture has no runtime ledger until the startup probes finish.
                        ledger = root / "home/.aleph/runtimes/ledger.json"
                        async with asyncio.timeout(60):
                            while not ledger.is_file():
                                await asyncio.sleep(0.1)
                    assert not skill_children(process.pid)
                    result["cold"] = await sample(process.pid)
                    if companion and lifecycle:
                        status = await rpc.result("skills.status")
                        assert status["catalog"] == "dormant", status
                        assert status["provider"]["state"] == "Cold", status
                        assert status["provider"]["selected_revision"] == "qa-v1", status
                        commands = await rpc.result("commands.list")
                        assert all(command["name"] != "skills-qa" for command in commands["commands"])
                        assert not skill_children(process.pid)
                    result["first_turn_ms"], first_request = await chat(rpc, fixture, "First Skills QA turn", True)
                    if companion and lifecycle:
                        offered = {tool["name"] for tool in first_request["tools"]}
                        assert markdown_tool in offered, offered
                        assert "skills-qa" not in offered, offered
                        observed = json.dumps(first_request)
                        assert "SKILLS_QA_MODEL_ONLY_932C" in observed
                        assert "SKILLS_QA_USER_ONLY_932C" not in observed
                        result["markdown_cli_first_turn"] = True
                    result["first_use"] = await sample(process.pid)
                    result["warm_turn_ms"], _ = await chat(rpc, fixture, "Warm Skills QA turn", True)
                    result["warm"] = await sample(process.pid)
                    if companion:
                        running = skill_children(process.pid)
                        assert len(running) == 1, running
                        if lifecycle:
                            refresh = await rpc.result("skills.refresh")
                            assert any(row["id"] == "skills-qa" for row in refresh["skills"]), refresh
                            commands = await rpc.result("commands.list")
                            names = {command["name"] for command in commands["commands"]}
                            assert {"skills-qa", "qa-user-only"} <= names, commands
                            assert "qa-model-only" not in names, commands
                            user_only = await rpc.call("tools.invoke", {
                                "tool_name": "skill_read", "arguments": {"skill_id": "qa-user-only"},
                            })
                            assert "error" in user_only, user_only
                            result["invocation_policy"] = True
                            listed = await rpc.result("tools.invoke", {
                                "tool_name": "skill_list", "arguments": {},
                            })
                            assert "skills-qa" in json.dumps(listed), listed
                            read = await rpc.result("tools.invoke", {
                                "tool_name": "skill_read", "arguments": {"skill_id": "skills-qa"},
                            })
                            assert "Synthetic skill instructions" in json.dumps(read), read
                            resource = await rpc.result("tools.invoke", {
                                "tool_name": "skill_read", "arguments": {
                                    "skill_id": "skills-qa", "file_name": "reference.md",
                                },
                            })
                            assert "SKILLS_QA_LEASED_RESOURCE" in json.dumps(resource), resource
                            result["explicit_skill_tools"] = True
                            await patch(rpc, provider_revision="missing-revision")
                            rejected = await rpc.result("skills.status")
                            assert rejected["provider"]["selected_revision"] == "qa-v1", rejected
                            assert skill_children(process.pid) == running
                            replacement = await patch(rpc, provider_revision="qa-v2")
                            assert TARGET in replacement["live_applied"], replacement
                            assert not Path(f"/proc/{running[0]}").exists()
                            running = skill_children(process.pid)
                            assert len(running) == 1, running
                        disabled = await patch(rpc, enabled=False)
                        assert TARGET in disabled["live_applied"], disabled
                        status = await rpc.result("skills.status")
                        assert status["catalog"] == "disabled", status
                        commands = await rpc.result("commands.list")
                        assert all(command["name"] != "skills-qa" for command in commands["commands"])
                        assert not skill_children(process.pid)
                        assert not Path(f"/proc/{running[0]}").exists()
                        result["disabled"] = await sample(process.pid)
                        if lifecycle:
                            _, disabled_request = await chat(rpc, fixture, "Disabled Skills QA turn", False)
                            offered = {tool["name"] for tool in disabled_request["tools"]}
                            assert markdown_tool not in offered, offered
                            result["markdown_cli_withdrawn"] = True
                            enabled = await patch(rpc, enabled=True)
                            assert TARGET in enabled["live_applied"], enabled
                            assert not skill_children(process.pid)
                            usage_path = root / "home/.aleph/skills/.usage.json"

                            def skill_uses():
                                if not usage_path.exists():
                                    return 0
                                usage = json.loads(usage_path.read_text(encoding="utf-8"))
                                return usage.get("skills-qa", {}).get("use_count", 0)

                            prior_uses = skill_uses()
                            await chat(rpc, fixture, "/skills-qa inspect the fixture", True)
                            assert skill_uses() == prior_uses + 1, "cold slash selection did not record use"
                            result["cold_slash"] = True
                            running = skill_children(process.pid)
                            assert len(running) == 1, running
                            crashed = running[0]
                            os.kill(crashed, signal.SIGKILL)
                            await wait_until(lambda: not Path(f"/proc/{crashed}").exists())
                            for _ in range(8):
                                recovered = await rpc.result("skills.refresh")
                                if recovered["catalog"] == "ready":
                                    break
                                await asyncio.sleep(0.25)
                            else:
                                raise AssertionError(f"Skills provider did not recover: {recovered}")
                            running = skill_children(process.pid)
                            assert len(running) == 1 and running[0] != crashed, running
                            result["crash_recovery"] = True

                            await patch(rpc, enabled=False)
                            await patch(rpc, enabled=True)
                            assert not skill_children(process.pid)
                            async with await connect(process, port) as other_ws:
                                other = Gateway(other_ws)
                                await other.result("connect", {"client_type": "cli"})
                                observations = await asyncio.gather(
                                    rpc.result("skills.refresh"), other.result("skills.refresh"),
                                )
                                assert all(observation["catalog"] == "ready" for observation in observations)
                                running = skill_children(process.pid)
                                assert len(running) == 1, running
                                result["concurrent_first_use"] = True

                                await other.result("events.subscribe", {"topics": ["tools.changed"]})
                                await patch(rpc, enabled=False)
                                async with asyncio.timeout(10):
                                    async for raw in other_ws:
                                        envelope = json.loads(raw)
                                        event = envelope.get("params", envelope)
                                        if not isinstance(event, dict) or event.get("topic") != "tools.changed":
                                            continue
                                        data = event.get("data", {})
                                        if (data.get("scope") == "skills"
                                                and data.get("detail", {}).get("state") == "Disabled"):
                                            assert data["detail"]["catalog_revision"] > 0
                                            break
                                    else:
                                        raise AssertionError("Gateway disconnected before Skills invalidation")
                                observed_off = await other.result("skills.status")
                                assert observed_off["catalog"] == "disabled", observed_off
                                assert not skill_children(process.pid)
                                result["status_invalidation_event"] = True
                            # A new client missed the change notification and can still observe the current state.
                            async with await connect(process, port) as reconnect_ws:
                                reconnected = Gateway(reconnect_ws)
                                await reconnected.result("connect", {"client_type": "cli"})
                                reconciled = await reconnected.result("skills.status")
                                assert reconciled["catalog"] == "disabled", reconciled
                                assert not skill_children(process.pid)
                                result["status_after_missed_event"] = True
                            await patch(rpc, enabled=True)

                            private_marker = "SKILLS_QA_WORKSPACE_ALPHA_932C"
                            projects = [root / "alpha", root / "beta"]
                            skill = projects[0] / ".aleph" / "skills" / "qa-workspace" / "SKILL.md"
                            skill.parent.mkdir(parents=True)
                            skill.write_text(
                                f"---\nname: qa-workspace\ndescription: {private_marker}\n---\n"
                                "Use this skill for the private workspace fixture.\n"
                            )
                            projects[1].mkdir()
                            for project in projects:
                                await rpc.result("projects.add", {"path": str(project), "name": project.name})
                            await chat(rpc, fixture, "Workspace alpha Skills QA", True,
                                       project=projects[0], marker=private_marker)
                            await chat(rpc, fixture, "Workspace beta Skills QA", False,
                                       project=projects[1], marker=private_marker)
                            result["workspace_isolation"] = True

                            plugin_id = "qa-skills-plugin"
                            plugin = root / "source" / plugin_id
                            plugin_manifest = plugin / "skills" / "qa-plugin-skill" / "SKILL.md"
                            plugin_manifest.parent.mkdir(parents=True)
                            plugin_marker = "SKILLS_QA_PLUGIN_932C"
                            (plugin / "package.json").write_text(json.dumps({
                                "name": plugin_id, "version": "1.0.0",
                                "pi": {"skills": ["skills"]},
                            }), encoding="utf-8")
                            plugin_manifest.write_text(
                                f"---\nname: qa-plugin-skill\ndescription: {plugin_marker}\n---\n"
                                "Local plugin skills fixture.\n", encoding="utf-8",
                            )
                            installed = await rpc.result("plugins.install", {"url": str(plugin)})
                            selector = installed["plugin"]["selector"]
                            assert selector == f"g:{plugin_id}", installed
                            await rpc.result("plugins.enable", {"selector": selector})
                            await chat(rpc, fixture, "Mounted plugin Skills QA turn", True, marker=plugin_marker)
                            await rpc.result("plugins.disable", {"selector": selector})
                            await chat(rpc, fixture, "Withdrawn plugin Skills QA turn", False, marker=plugin_marker)
                            result["plugin_skill_withdrawal"] = True

                            await rpc.result("skills.update", {"skill_id": "skills-qa", "enabled": False})
                            await chat(rpc, fixture, "Individually disabled Skills QA turn", False)
                            await rpc.result("skills.update", {"skill_id": "skills-qa", "enabled": True})
                            await chat(rpc, fixture, "Individually enabled Skills QA turn", True)
                            await rpc.result("skills.remove", {"skill_id": "skills-qa"})
                            manifest = root / "home/.aleph/skills/skills-qa/SKILL.md"
                            assert not manifest.exists(), manifest
                            refreshed = await rpc.result("skills.refresh")
                            assert all(row["id"] != "skills-qa" for row in refreshed["skills"]), refreshed
                            await chat(rpc, fixture, "Removed Skills QA turn", False)
                            result["managed_skill_update_and_removal"] = True

                            install_name = "qa-installed-cli"
                            install_file = root / f"{install_name}.skill.md"
                            install_file.write_text(
                                f"---\nname: {install_name}\ndescription: QA installed Markdown CLI\n"
                                "metadata:\n  requires:\n    bins: [echo]\n  aleph: {}\n---\n"
                                "Run echo with the requested fixture message.\n",
                                encoding="utf-8",
                            )
                            installed = await rpc.result("skills.install", {"url": str(install_file)})
                            assert any(row["name"] == install_name for row in installed["skills"]), installed
                            _, model_request = await chat(rpc, fixture, "Installed Markdown CLI QA turn", False)
                            assert install_name in {tool["name"] for tool in model_request["tools"]}
                            result["managed_markdown_install"] = True
                    await rpc.result("daemon.shutdown")
                await asyncio.wait_for(process.wait(), 45)
                assert process.returncode == 0, process.returncode
                if companion and lifecycle:
                    assert not Path(f"/proc/{running[0]}").exists()
                return result
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()


async def run(args, root):
    for index in range(args.repeats):
        pairs = [("base", args.base, None), ("branch", args.branch, args.companion)]
        if index % 2:
            pairs.reverse()
        for label, gateway, companion in pairs:
            if gateway:
                result = await measure(
                    root / f"{index}-{label}", gateway, companion, args.skills,
                    index == 0 and args.base is None,
                    after_runtime_probes=args.after_runtime_probes,
                )
                print(json.dumps({"trial": index, "build": label, **result}), flush=True)
    if args.base is not None:
        result = await measure(root / "branch-lifecycle", args.branch, args.companion,
                               args.skills, True)
        print(json.dumps({"build": "branch-lifecycle", **result}), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--branch", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--companion", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--base", type=lambda path: Path(path).resolve())
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--skills", type=int, default=120)
    parser.add_argument(
        "--after-runtime-probes", action="store_true",
        help="Sample the paired cold stage after the startup runtime probes have finished.",
    )
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.output:
        args.output.mkdir(parents=True)
        asyncio.run(run(args, args.output.resolve()))
    else:
        cache = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache"))
        cache.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="aleph-skills-qa-", dir=cache) as path:
            asyncio.run(run(args, Path(path)))


if __name__ == "__main__":
    main()
