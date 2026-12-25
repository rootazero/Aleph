"""Drive the real macOS Panel on an IPC-only Core and check the effect on disk."""
import json
import os
from pathlib import Path
import subprocess
import sys
import uuid

QA = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(QA))

WAITING = ("Waiting for approval", "等待审批", "等待批准", "等待授权")
ALLOW_ONCE = ("Allow once", "允许一次")
ALLOW_SESSION = ("Allow for this conversation", "本次会话允许")
DENY = ("Deny", "拒绝")
CONFIRM_DENY = ("Confirm denial", "Confirm deny", "确认拒绝")


def composer_idle(labels):
    busy = {"Stop", "停止", *WAITING, *ALLOW_ONCE, *ALLOW_SESSION, *DENY, *CONFIRM_DENY}
    return (labels.isdisjoint(busy)
            and bool(labels.intersection({"Message", "消息"}))
            and bool(labels.intersection({"Send", "发送", "Voice conversation", "语音对话"})))


def verify(server, shell, winlist, out, helper, decision):
    import auto_mode_gateway as core
    from fixture_provider import APPROVAL_CONTENT, APPROVAL_FILE
    from session_restart import native, wait_for
    from nsh_s2_shell.run import Desktop
    from standalone_desktop_ipc import tcp_listeners

    allow = decision in ("allow", "revoke")
    out.mkdir(parents=True)
    with core.desktop_profile(out, lambda _: "Fixture finished") as (home, _):
        root = home.parent
        with (home / "config.toml").open("a") as config:
            config.write('\n[policies]\nexec_tier = "ask"\n')
        with core.start_desktop(server, home, out, tmpdir=os.environ["ALEPH_QA_IPC_DIR"]) as (rpc, process):
            assert not tcp_listeners(process.pid)
            endpoint = core.native_endpoint(server, home, process)
            env = dict(core.fixture_env(home), ALEPH_SHELL_PANEL="tsx", ALEPH_SHELL_HOTKEY="disabled")
            desktop = Desktop(shell, winlist, root, env, out)

            def exercise(pid):
                def wait(name, *options):
                    labels = wait_for(helper, pid, out / (name + ".json"), lambda labels: labels.intersection(options))
                    return next(label for label in options if label in labels)

                def press(label):
                    native(helper, "press", pid, label)

                def send(start, submit, text):
                    composer = wait(start, "Message", "消息")
                    native(helper, "replace-text", pid, composer, text)
                    wait(submit + "-draft", text)
                    press(wait(submit, "Send", "发送"))

                send("start", "send", "Approve fixture write")
                opened = wait("request", *ALLOW_ONCE, *WAITING)
                if opened not in ALLOW_ONCE:
                    press(opened)
                affirmative = wait("approve", *ALLOW_ONCE)
                pending = rpc("exec.approvals.pending", {})["pending"]
                assert len(pending) == 1 and not list(root.rglob(APPROVAL_FILE))
                if decision == "cancel":
                    press(wait("cancel", "Stop", "停止"))
                elif decision == "revoke":
                    press(wait("grant", *ALLOW_SESSION))
                elif allow:
                    press(affirmative)
                else:
                    press(wait("deny", *DENY))
                    press(wait("confirm", *CONFIRM_DENY))
                wait_for(helper, pid, out / "done.json", composer_idle)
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
                    send("again", "resend", "Retry fixture write")
                    wait("fresh", *ALLOW_ONCE, *WAITING)
                    fresh = rpc("exec.approvals.pending", {})["pending"]
                    assert len(fresh) == 1 and fresh[0]["record"]["id"] != pending[0]["record"]["id"]
                    press(wait("stop-again", "Stop", "停止"))
                    wait_for(helper, pid, out / "cancelled-again.json", composer_idle)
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

            desktop.run("approval", {"ALEPH_SHELL_PANEL_IPC": str(endpoint)}, settle=6, action=exercise, capture_screen=False)


def run(server, shell, winlist, out):
    from nsh_s2_shell.session_restart import native

    out.mkdir(parents=True)
    helper = out / "ax"
    subprocess.run(["swiftc", QA / "nsh_s2_shell/session_restart_ax.swift", "-o", helper], check=True)
    native(helper, "check")
    for decision in ("cancel", "revoke", "allow", "deny"):
        verify(server, shell, winlist, out / decision, helper, decision)
