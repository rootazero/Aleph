"""Drive the real macOS Panel on an IPC-only Core and check the effect on disk."""
import json
import os
from pathlib import Path
import subprocess
import sys
import uuid

QA = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(QA))
import auto_mode_gateway as core
from fixture_provider import APPROVAL_CONTENT, APPROVAL_FILE
from session_restart import launch_shell, native, stop_shell, wait_for
from standalone_desktop_ipc import tcp_listeners


def verify(server, shell, out, helper, decision):
    allow = decision in ("allow", "revoke")
    out.mkdir(parents=True)
    with core.desktop_profile(out, lambda _: "Fixture finished") as (home, _):
        root = home.parent
        with (home / "config.toml").open("a") as config:
            config.write('\n[policies]\nexec_tier = "ask"\n')
        with core.start_desktop(server, home, out, tmpdir=os.environ["ALEPH_QA_IPC_DIR"]) as (rpc, process):
            assert not tcp_listeners(process.pid)
            endpoint = core.native_endpoint(server, home, process)
            pid = launch_shell(helper, shell, "Approval", root, core.fixture_env(home), endpoint)

            def wait(name, *options):
                labels = wait_for(helper, pid, out / (name + ".json"), lambda labels: labels.intersection(options))
                return next(label for label in options if label in labels)

            def press(label):
                native(helper, "press", pid, label)

            try:
                try:
                    wait("window", "Aleph")
                    native(helper, "size", pid, 1120, 760)
                    composer = wait("start", "Message", "消息")
                except TimeoutError:
                    if not (out / "start.json").exists():
                        raise
                    rows = json.loads((out / "start.json").read_text())
                    if any(label != "Aleph" for row in rows for label in row["labels"]):
                        raise
                    stop_shell(pid)
                    pid = launch_shell(helper, shell, "Retry", root, core.fixture_env(home), endpoint)
                    wait("retry-window", "Aleph")
                    native(helper, "size", pid, 1100, 720)
                    composer = wait("retry", "Message", "消息")
                native(helper, "replace-text", pid, composer, "Approve fixture write")
                press(wait("send", "Send", "发送"))
                buttons = ("Allow once", "允许一次")
                opened = wait("request", *buttons, "Waiting for approval", "等待审批", "等待批准", "等待授权")
                if opened not in buttons:
                    press(opened)
                affirmative = wait("approve", *buttons)
                pending = rpc("exec.approvals.pending", {})["pending"]
                assert len(pending) == 1 and not list(root.rglob(APPROVAL_FILE))
                if decision == "cancel":
                    press(wait("cancel", "Stop", "停止"))
                elif decision == "revoke":
                    press(wait("grant", "Allow for this conversation", "本次会话允许"))
                elif allow:
                    press(affirmative)
                else:
                    press(wait("deny", "Deny", "拒绝"))
                    press(wait("confirm", "Confirm denial", "Confirm deny", "确认拒绝"))
                wait("done", "Send", "发送")
                assert not rpc("exec.approvals.pending", {})["pending"]
                if decision == "cancel":
                    try:
                        rpc("exec.approval.resolve", {
                            "id": pending[0]["record"]["id"], "decision": "allow-once",
                            "idempotency_key": str(uuid.uuid4()),
                        })
                    except RuntimeError as error:
                        assert "Approval not found or already resolved" in str(error), error
                    else:
                        raise AssertionError("stale approval was accepted after cancellation")
                    # An interrupted confirmation must not become a standing refusal.
                    native(helper, "replace-text", pid, wait("again", "Message", "消息"), "Retry fixture write")
                    press(wait("resend", "Send", "发送"))
                    wait("fresh", *buttons, "Waiting for approval", "等待审批", "等待批准", "等待授权")
                    fresh = rpc("exec.approvals.pending", {})["pending"]
                    assert len(fresh) == 1 and fresh[0]["record"]["id"] != pending[0]["record"]["id"]
                    press(wait("stop-again", "Stop", "停止"))
                    wait("cancelled-again", "Send", "发送")
                    assert not rpc("exec.approvals.pending", {})["pending"]
                effects = [file.read_text() for file in root.rglob(APPROVAL_FILE)]
                assert effects == ([APPROVAL_CONTENT] if allow else []), effects
                if decision == "revoke":
                    assert len(rpc("exec.grants.list", {})["grants"]) == 1
                    press(wait("menu", "Appearance and settings", "外观与设置"))
                    press(wait("policies", "Settings page: Policies", "设置页：策略"))
                    def is_revoke(label):
                        return label.startswith(("Revoke grant for ", "撤销 "))
                    labels = wait_for(helper, pid, out / "grants.json", lambda labels: any(map(is_revoke, labels)))
                    press(next(filter(is_revoke, labels)))
                    press(wait("confirm", "Confirm grant revocation", "确认撤销授权"))
                    wait("revoked", "Standing grant revoked.", "已撤销长期授权。")
                    assert not rpc("exec.grants.list", {})["grants"]
                (out / "result.json").write_text(json.dumps(dict(decision=decision, writes=len(effects))))
            finally:
                stop_shell(pid)


def run(server, shell, out):
    out.mkdir(parents=True)
    helper = out / "ax"
    subprocess.run(["swiftc", QA / "nsh_s2_shell/session_restart_ax.swift", "-o", helper], check=True)
    native(helper, "check")
    for decision in ("cancel", "revoke", "allow", "deny"):
        verify(server, shell, out / decision, helper, decision)
