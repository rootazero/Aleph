"""Check live session tier updates and turn envelopes through the Gateway."""

import asyncio
import json
from pathlib import Path
import sys
import tempfile

repo = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(repo / "qa" / "nsh_s2_shell"))
sys.path.insert(0, str(repo / "qa" / "busy_input"))
from verify_loop_wakeups import (  # noqa: E402
    Gateway,
    HOST,
    WakeupModel,
    configure,
    desktop_peer,
    gateway,
    socket_port,
    wait_until,
    websockets,
)
from lib import SessionLog  # noqa: E402


async def main(server):
    model = WakeupModel()
    scratch = repo / "target" / "permission-evidence"
    scratch.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="permission-wire-", dir=scratch))
    print(f"scratch dir {root}", flush=True)
    with tempfile.TemporaryDirectory(prefix="aleph-permission-socket-") as socket_dir:
        endpoint = Path(socket_dir) / "panel.sock"
        async with await asyncio.start_server(model.handle, HOST, 0) as model_server:
            port = socket_port()
            config, env = configure(root, port, model_server.sockets[0].getsockname()[1])
            config.write_text(
                config.read_text().replace("[memory]\nenabled = true", "[memory]\nenabled = false")
                + '\n[policies]\nexec_tier = "ask"\n'
            )
            db = Path(env["ALEPH_HOME"]) / "data" / "sessions.db"
            async with (
                gateway(server, root, env, port, "gateway", desktop_endpoint=endpoint) as operator,
                desktop_peer(endpoint) as (panel, panel_updates),
                desktop_peer(endpoint) as (observer, observer_updates),
            ):
                start = await operator.result("chat.send", {"message": "QA initialize tier", "channel": "gui:tier-qa"})
                session = start["session_key"]
                params = {"session_key": session}

                async def finished(run_id):
                    async def outcome():
                        return SessionLog(db).runs().get(run_id)

                    await wait_until(outcome, lambda result: result is not None, "turn did not finish")

                async def envelope(run_id):
                    async def read():
                        for event in SessionLog(db).payloads("run_started"):
                            if event.get("run_id") == run_id:
                                return event["envelope"]
                        return None

                    return await wait_until(read, lambda result: result is not None, "turn did not start")

                async def history(client):
                    result = await client("chat.history", params)
                    return result["session"].get("exec_tier")

                async def set_tier(client, value):
                    await history(panel)
                    await history(observer)
                    panel_updates.clear()
                    observer_updates.clear()
                    ack = await client("sessions.patch", params | {"metadata": {"exec_tier": value}})
                    assert ack == params | {"updated": True}, ack
                    for client, updates in [(panel, panel_updates), (observer, observer_updates)]:
                        async def read():
                            return await history(client), session in updates

                        await wait_until(read, lambda result: result == (value, True), "subscriber did not see tier")
                    print(f"patch {value!r}: both peers received an update and read back the saved tier", flush=True)

                async def send(message):
                    result = await operator.result("chat.send", params | {"message": message})
                    return result["run_id"]

                await finished(start["run_id"])
                await set_tier(operator.result, "auto")
                held = await send("QA hold the manual turn")
                await asyncio.wait_for(model.held_turn_entered.wait(), 15)
                try:
                    assert (await envelope(held))["exec_tier"] == "auto"
                    await set_tier(panel, "plan")
                    assert (await envelope(held))["exec_tier"] == "auto"
                    print("active turn kept Auto after the stored tier changed to Plan", flush=True)
                finally:
                    model.release_held_turn.set()
                await finished(held)
                following = await send("QA check next tier")
                assert (await envelope(following))["exec_tier"] == "plan"
                await finished(following)
                print("next turn captured Plan", flush=True)
                rejected = await operator.call("sessions.patch", params | {"metadata": {"exec_tier": "unknown"}})
                assert "error" in rejected and await history(panel) == "plan", rejected
                print(f"invalid tier rejected by Core, code {rejected['error']['code']}", flush=True)

                principal = await operator.result("users.create", {"display_name": "Tier QA Member", "role": "member"})
                ticket = await operator.result("gateway.ticket.create", {"user_id": principal["user"]["user_id"]})
                async with websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None) as socket:
                    member = Gateway(socket)
                    await member.result("connect", {"client_type": "panel", "bootstrap_ticket": ticket["ticket"],
                                                    "device_id": "tier-qa-member", "device_name": "Tier QA Member"})
                    foreign = await member.call("sessions.patch", params | {"metadata": {"exec_tier": "ask"}})
                    assert "error" in foreign and await history(panel) == "plan", foreign
                    print(f"foreign session patch rejected by Core, code {foreign['error']['code']}", flush=True)
                await set_tier(operator.result, None)
                inherited = await send("QA check inherited tier")
                assert (await envelope(inherited))["exec_tier"] == "ask"
                await finished(inherited)
                print("clearing the stored tier returned the next turn to global Ask", flush=True)


if __name__ == "__main__":
    asyncio.run(main(Path(sys.argv[1]).resolve()))
