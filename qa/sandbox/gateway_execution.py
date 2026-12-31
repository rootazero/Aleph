"""Exercise ordinary Gateway Bash and live Sandbox selection on a trusted local host."""

import argparse
import asyncio
import json
from pathlib import Path
import shutil
import sys
import uuid

from gateway_startup import Gateway, HOST, Model, assert_cold, configure, configure_shell, connect, discover, socket_port
from release_lifecycle import installed_provider, processes, sha256


MARKER = "sandbox-gateway-bash-receipt"
TOOL_USE_ID = "toolu_sandbox_qa"


class ShellModel(Model):
    def arm(self):
        self.result = asyncio.get_running_loop().create_future()
        self.called = False
        return self.result

    def sse(self, request, text):
        if not hasattr(self, "result") or self.result.done():
            return super().sse(request, text)
        for message in request["messages"]:
            content = message.get("content")
            if isinstance(content, list):
                for block in content:
                    if block.get("type") == "tool_result" and block.get("tool_use_id") == TOOL_USE_ID:
                        self.result.set_result(block)
                        return super().sse(request, "QA command was observed")
        if self.called or not any(tool["name"] == "bash" for tool in request.get("tools", [])):
            return super().sse(request, text)
        self.called = True
        return bash_tool_use(request, TOOL_USE_ID, {"cmd": f"echo {MARKER}"})


def bash_tool_use(request, tool_id, arguments):
    frames = [
        ("message_start", {"message": {"id": f"msg_{tool_id.removeprefix('toolu_')}", "type": "message",
            "role": "assistant",
            "model": request["model"], "content": [], "stop_reason": None, "stop_sequence": None,
            "usage": {"input_tokens": 1, "output_tokens": 0}}}),
        ("content_block_start", {"index": 0, "content_block": {"type": "tool_use", "id": tool_id,
            "name": "bash", "input": {}}}),
        ("content_block_delta", {"index": 0, "delta": {"type": "input_json_delta",
            "partial_json": json.dumps(arguments)}}),
        ("content_block_stop", {"index": 0}),
        ("message_delta", {"delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 4}}),
        ("message_stop", {}),
    ]
    return "".join(f"event: {kind}\ndata: {json.dumps(body | {'type': kind})}\n\n"
                   for kind, body in frames).encode()


def stage_revision(source, root, revision, protocol, binary=None):
    root.mkdir()
    executable = root / source.name
    shutil.copy2(binary or source, executable)
    manifest = json.loads((source.parent / "manifest.json").read_text(encoding="utf-8"))
    manifest.update(revision=revision, protocol=protocol, sha256=sha256(executable))
    (root / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    return executable


async def run_bash(rpc, model, channel, expect_success=True):
    future = model.arm()
    result = await rpc.result("chat.send", {"message": "Run the local sandbox QA command", "channel": channel})
    assert result.get("run_id"), result
    receipt = await asyncio.wait_for(future, timeout=35)
    if expect_success:
        output = json.loads(receipt["content"])
        assert output["success"] and output["exit_code"] == 0 and not receipt.get("is_error"), receipt
        assert MARKER in output["stdout"].splitlines(), receipt
    else:
        rendered = json.dumps(receipt["content"])
        assert "disabled" in rendered.lower() and MARKER not in rendered, receipt
    return receipt


async def patch(rpc, **patch):
    return await rpc.result("config.patch", {"path": "sandbox", "patch": patch, "health_check": False,
                                             "dry_run": False})


async def serving(rpc, pid, executable, expect_observations=None):
    status = await discover(rpc)
    assert status and status["state"] == "Ready" and status["selected_enabled"], status
    assert status["active_revision"] == executable.parent.name, status
    if expect_observations is not None:
        assert ("native" in status) == expect_observations, status
        if expect_observations:
            native = status["native"]
            assert native["generation"] == status["generation"], status
            foreground = next(mode for mode in native["modes"] if mode["mode"] == "foreground")
            terminal = foreground["last_terminal"]
            assert terminal["spawned"] and terminal["reaped"] and terminal["failure"] is None, terminal
            if native["platform"] == "linux/bwrap":
                assert terminal["native"]["mechanism"] == "linux_landlock", terminal
            if native["platform"] == "windows/token":
                assert terminal["native"] == {"mechanism": "windows_launcher_job_assigned"}, terminal
    rows = await asyncio.to_thread(processes)
    children = {key: row for key, row in rows.items() if row["parent"] == pid}
    assert len(children) == 1, children
    image = next(iter(children.values()))["image"]
    assert image and executable.samefile(image), children
    return status, children


async def probe(server, work, provider, replacement, incompatible, expect_observations=None,
                expect_replacement_observations=None):
    model = ShellModel()
    async with await asyncio.start_server(model.handle, HOST, 0) as model_server:
        port = socket_port()
        setup = configure_shell if sys.platform == "win32" else configure
        config, env = setup(work, port, model_server.sockets[0].getsockname()[1])
        with config.open("a", encoding="utf-8") as file:
            file.write("\n[sandbox]\nenabled = true\n")
        with (work / "gateway.log").open("wb") as log:
            core = await asyncio.create_subprocess_exec(str(server), "--config", str(config), "--port", str(port),
                                                        "start", cwd=work, env=env, stdout=log, stderr=log)
            try:
                async with await connect(core, port) as socket:
                    rpc = Gateway(socket)
                    await rpc.result("connect", {"client_type": "cli"})
                    cold = await assert_cold(rpc, core.pid, "Cold")
                    first_tool = await run_bash(rpc, model, "gui:sandbox-first")
                    incumbent, incumbent_children = await serving(rpc, core.pid, provider, expect_observations)
                    rejected = await patch(rpc, provider_revision=incompatible)
                    assert rejected["success"] and "sandbox" not in rejected.get("live_applied", []), rejected
                    assert "protocol" in json.dumps(rejected["warnings"]).lower(), rejected
                    retained, retained_children = await serving(rpc, core.pid, provider, expect_observations)
                    assert retained["generation"] == incumbent["generation"], (incumbent, retained)
                    assert retained["selected_revision"] == incumbent["selected_revision"], retained
                    assert retained_children.keys() == incumbent_children.keys(), retained_children
                    await run_bash(rpc, model, "gui:sandbox-incumbent")
                    changed = await patch(rpc, provider_revision=replacement.parent.name)
                    assert "sandbox" in changed.get("live_applied", []), changed
                    await assert_cold(rpc, core.pid, "Cold")
                    second_tool = await run_bash(rpc, model, "gui:sandbox-replacement")
                    successor, successor_children = await serving(rpc, core.pid, replacement, expect_replacement_observations)
                    assert successor["generation"] > incumbent["generation"], (incumbent, successor)
                    assert successor["selected_revision"] == replacement.parent.name, successor
                    disabled = await patch(rpc, enabled=False)
                    assert "sandbox" in disabled.get("live_applied", []), disabled
                    await assert_cold(rpc, core.pid, "Disabled")
                    denial = await run_bash(rpc, model, "gui:sandbox-disabled", expect_success=False)
                    await assert_cold(rpc, core.pid, "Disabled")
                    rollback = await patch(rpc, enabled=True, provider_revision="bundled")
                    assert "sandbox" in rollback.get("live_applied", []), rollback
                    await assert_cold(rpc, core.pid, "Cold")
                    rollback_tool = await run_bash(rpc, model, "gui:sandbox-bundled")
                    restored, restored_children = await serving(rpc, core.pid, provider, expect_observations)
                    assert restored["selected_revision"] == "bundled", restored
                    assert restored["generation"] > successor["generation"], (successor, restored)
                    await rpc.result("daemon.shutdown")
                assert await asyncio.wait_for(core.wait(), timeout=20) == 0
                still_serving = await asyncio.to_thread(processes)
                owned_pids = incumbent_children.keys() | successor_children.keys() | restored_children.keys()
                assert owned_pids.isdisjoint(still_serving), still_serving
            finally:
                if core.returncode is None:
                    core.kill()
                    await core.wait()
    return {"first_cold": cold, "incumbent": incumbent, "incumbent_processes": incumbent_children,
            "incompatible_patch": rejected, "retained": retained, "replacement_patch": changed,
            "successor": successor, "successor_processes": successor_children, "disable_patch": disabled,
            "first_tool": first_tool, "second_tool": second_tool, "disabled_tool": denial,
            "rollback_patch": rollback, "restored": restored, "restored_processes": restored_children,
            "rollback_tool": rollback_tool}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--work-root", type=Path, required=True, help="trusted directory for an isolated test installation")
    parser.add_argument("--receipt", type=Path, required=True)
    parser.add_argument("--incompatible-provider", type=Path,
                        help="provider built against a different wire version; default tests incompatible metadata")
    parser.add_argument("--replacement-provider", type=Path,
                        help="provider binary for the in-place compatible revision switch")
    parser.add_argument("--observations", choices=("both", "bundled", "replacement", "neither"),
                        help="assert which ready peers negotiate native observations")
    args = parser.parse_args()
    source_server = args.server.resolve(strict=True)
    source_provider = installed_provider(source_server)
    args.work_root.mkdir(parents=True, exist_ok=True)
    work = (args.work_root / f"sandbox-gateway-exec-{uuid.uuid4().hex}").resolve()
    work.mkdir()
    server = work / source_server.name
    shutil.copy2(source_server, server)
    root = work / "aleph-providers" / "sandbox"
    root.mkdir(parents=True)
    version = source_provider.parent.name
    provider = root / version / source_provider.name
    shutil.copytree(source_provider.parent, provider.parent)
    (root / "default-revision").write_text(version + "\n", encoding="utf-8")
    protocol = json.loads((provider.parent / "manifest.json").read_text(encoding="utf-8"))["protocol"]
    replacement = stage_revision(provider, root / "0.0.901", "0.0.901", protocol,
                                 binary=args.replacement_provider)
    incompatible = stage_revision(provider, root / "0.0.902", "0.0.902",
                                  protocol if args.incompatible_provider else protocol + 1,
                                  binary=args.incompatible_provider)
    args.receipt.parent.mkdir(parents=True, exist_ok=True)
    bundled_expected = None if args.observations is None else args.observations in ("both", "bundled")
    replacement_expected = None if args.observations is None else args.observations in ("both", "replacement")
    try:
        receipt = asyncio.run(probe(server, work, provider, replacement, incompatible.parent.name,
                                    bundled_expected, replacement_expected))
    finally:
        log = work / "gateway.log"
        if log.is_file():
            shutil.copyfile(log, args.receipt.with_suffix(".gateway.log"))
    receipt |= {"server_sha256": sha256(server), "provider_sha256": sha256(provider), "work": str(work),
                "replacement_provider_sha256": sha256(replacement),
                "incompatible_provider_sha256": sha256(incompatible),
                "incompatible_provider_check": "wire" if args.incompatible_provider else "manifest"}
    args.receipt.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(args.receipt)


if __name__ == "__main__":
    main()
