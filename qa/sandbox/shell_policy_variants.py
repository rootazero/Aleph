"""Compare Shell ownership and ingress with real dialogue children, without a Gateway.

The two connections use gui:chat. The paired policy is installed first (Ask),
then the desktop policy (Full). Both require consent for each input frame.
The fixture approves requests, injecting lifecycle changes before delivery.
"""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager, ExitStack
import json
import multiprocessing
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from shell_interaction import JOB_TIMEOUT_S, MeasurementError, TURN_TIMEOUT_S


VARIANTS = ("core", "terminal", "service", "message", "shared")
SCENARIOS = ("local", "remote", "revoked", "disconnect", "human", "retired", "cleanup")
DIALOGUE = Path(__file__).with_name("interaction_fixture.py").resolve()


class JobTable:
    """One slot so that opening a second job exercises eviction."""

    def __init__(self, owner, root, exits):
        self.owner = owner
        self.root = root
        self.process = None
        self.exits = exits

    def start(self, job):
        self.finish("evicted")
        self.job = job
        self.process = subprocess.Popen(
            [sys.executable, "-I", "-S", str(DIALOGUE), "dialogue"], cwd=self.root,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        # Do not deliver an event until the child is actually waiting for input.
        with ThreadPoolExecutor(max_workers=1) as reader:
            first = reader.submit(self.process.stdout.readline)
            try:
                self.prompt = first.result(timeout=JOB_TIMEOUT_S)
            except BaseException:
                process, self.process = self.process, None
                with process:
                    process.kill()
                raise
        if self.prompt != b"prompt boolean\n":
            raise MeasurementError(f"unexpected dialogue prompt: {self.prompt!r}")

    def finish(self, reason, frame=None):
        if self.process is None:
            return
        process, self.process = self.process, None
        with process:
            try:
                out, err = process.communicate(frame, timeout=JOB_TIMEOUT_S)
            except BaseException:
                process.kill()
                process.communicate()
                raise
        if err or process.returncode:
            raise MeasurementError(f"dialogue exit {process.returncode}: {err!r}")
        self.exits.append({
            "job": self.job, "owner": self.owner, "owner_pid": os.getpid(),
            "pid": process.pid, "reason": reason, "code": process.returncode,
            "lines": (self.prompt + out).decode().splitlines(),
        })


def _serve(pipe, root):
    jobs = JobTable("service", root, [])
    with pipe:
        try:
            jobs.start("ai")
            pipe.send(jobs.process.pid)
            if not pipe.poll(JOB_TIMEOUT_S):
                raise TimeoutError("missing service decision")
            jobs.finish(*pipe.recv())
            pipe.send(jobs.exits)
        finally:
            jobs.finish("cleanup")


@contextmanager
def service_job(root, exits):
    context = multiprocessing.get_context("spawn")
    client, server = context.Pipe()
    worker = context.Process(target=_serve, args=(server, root))
    with client, server, closing(worker):
        worker.start()
        server.close()
        try:
            if not client.poll(TURN_TIMEOUT_S):
                raise TimeoutError("service startup")
            pid = client.recv()
            yield lambda reason, frame: client.send((reason, frame))
            if not client.poll(TURN_TIMEOUT_S):
                raise TimeoutError("service cleanup")
            receipt, = client.recv()
            if receipt["pid"] != pid or receipt["owner_pid"] != worker.pid:
                raise MeasurementError("service job identity changed")
            exits.append(receipt)
        finally:
            client.close()
            worker.join(JOB_TIMEOUT_S)
            if worker.is_alive():
                worker.kill()
                worker.join()
        if worker.exitcode != 0:
            raise MeasurementError(f"service exit {worker.exitcode}")
        receipt["owner_exit"] = worker.exitcode


def exercise(variant: str, scenario: str) -> dict:
    if variant not in VARIANTS or scenario not in SCENARIOS:
        raise ValueError((variant, scenario))

    routes = {"local": "desktop_ipc", "remote": "gateway_panel"}
    channels = {}
    if variant == "shared":
        routes = dict.fromkeys(routes, "gui:chat")
    elif variant == "message":
        channels["desktop"] = "desktop_ipc"
    policies = {routes["remote"]: "Ask", routes["local"]: "Full"}
    origin = "remote" if scenario in ("remote", "revoked") else "local"
    connections = set(routes)
    approvals = []

    def current_key():
        if origin not in connections:
            return None
        if variant == "message" and origin == "local":
            return channels.get("desktop")
        return routes[origin]

    key = current_key()
    if policies[key] == "Ask":
        approvals.append("launch")
    exits = []
    with tempfile.TemporaryDirectory() as root, ExitStack() as stack:
        terminal = JobTable("terminal", root, exits)
        stack.callback(terminal.finish, "teardown")
        human = None
        if scenario == "human":
            terminal.start("human")
            human = terminal.process

        if variant == "service":
            deliver = stack.enter_context(service_job(root, exits))
        else:
            jobs = terminal
            if variant != "terminal":
                jobs = JobTable("core", root, exits)
                stack.callback(jobs.finish, "teardown")
            jobs.start("ai")
            deliver = jobs.finish

        if scenario == "cleanup":
            deliver("cleanup", None)
        else:
            approvals.append("input")
            # The same events occur during the pending approval for every route.
            if scenario == "revoked":
                del policies[key]
            elif scenario == "disconnect":
                connections.remove(origin)
            elif scenario == "retired":
                channels.pop("desktop", None)
            if current_key() == key and key in policies:
                deliver("delivered", b"yes\n")
            else:
                deliver("withdrawn", None)
        closed = int(human is not None and human.poll() is not None)

    return {
        "effects": sum(line.startswith("answer ") for job in exits for line in job["lines"]),
        "owners": sorted({job["owner"] for job in exits}),
        "closed": closed, "prompts": len(approvals),
        "origin": origin, "key": key, "approvals": approvals, "exits": exits,
    }


if __name__ == "__main__":
    print(json.dumps({variant: {case: exercise(variant, case) for case in SCENARIOS}
                      for variant in VARIANTS}, indent=2))
