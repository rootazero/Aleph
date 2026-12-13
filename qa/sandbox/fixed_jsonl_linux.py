#!/usr/bin/env python3
"""Check Linux fixed JSONL admission, the live jq stream and delegated cleanup."""

import array
import base64
import fcntl
import json
import os
from pathlib import Path
import socket
import stat
import struct
import subprocess
import sys
import time


if not __debug__:
    raise SystemExit("This test requires Python assertions")
if len(sys.argv) != 4 or sys.argv[3] not in {"ssh", "delegated"}:
    raise SystemExit("usage: fixed_jsonl_linux.py ROOT OUTPUT ssh|delegated")

ROOT = Path(sys.argv[1]).resolve()
OUTPUT = Path(sys.argv[2]).resolve()
PROVIDER = ROOT / "aleph-sandbox-provider"
CONFIG = {
    "linux": {},
    "windows": {},
    "deny_read_globs": [],
    "allow_unix_sockets": [],
    "dangerously_allow_all_unix_sockets": False,
    "allow_local_binding": False,
}
GENERATION = 7
JOB = {"generation": GENERATION, "sequence": 1}


def event(stream, frames):
    header = stream.read(4)
    assert len(header) == 4, header
    length, = struct.unpack(">I", header)
    assert 0 < length < 1048576, length
    data = stream.read(length)
    assert len(data) == length, data
    frames.write(header + data)
    frames.flush()
    return json.loads(data)


def descriptor(channel, kind, fd):
    payload = struct.pack(">BQQ", kind, JOB["generation"], JOB["sequence"])
    rights = array.array("i", [fd])
    sent = channel.sendmsg([payload], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, rights)])
    assert sent == len(payload)


def identity(path):
    stat = path.stat()
    return {"device": stat.st_dev, "inode": stat.st_ino}


label = sys.argv[3]
expected_state = {"ssh": "blocked", "delegated": "preconditions_checked"}[label]
CONFIG["linux"] = {"cpu_quota_percent": 50, "max_pids": 16}
FIXTURE = b'{"sample":true,"values":[1,2]}\n[1,2,3]\n"demo"\n'
EXPECTED = [
    {"kind": "object", "count": 2},
    {"kind": "array", "count": 3},
    {"kind": "string", "count": None},
]
ARGS = ["-M", "-c", "--unbuffered",
        '{kind:type, count:(if type == "array" or type == "object" then length else null end)}',
        "/records"]


def send(output, requests, /, **request):
    encoded = json.dumps(request).encode()
    frame = struct.pack(">I", len(encoded)) + encoded
    requests.write(frame)
    requests.flush()
    output.write(frame)
    output.flush()


def fixed_writer(channel):
    payload, ancillary, flags, _ = channel.recvmsg(17, socket.CMSG_SPACE(array.array("i").itemsize),
                                                  socket.MSG_CMSG_CLOEXEC)
    assert not flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC), flags
    assert struct.unpack(">BQQ", payload) == (2, JOB["generation"], JOB["sequence"]), payload
    [(level, kind, data)] = ancillary
    assert (level, kind) == (socket.SOL_SOCKET, socket.SCM_RIGHTS), ancillary
    rights = array.array("i")
    rights.frombytes(data)
    [writer] = rights
    assert stat.S_ISFIFO(os.fstat(writer).st_mode)
    assert fcntl.fcntl(writer, fcntl.F_GETFL) & os.O_ACCMODE == os.O_WRONLY
    return writer


def check_isolated_process(provider_pid):
    membership = (Path("/proc") / str(provider_pid) / "cgroup").read_text().strip()
    hierarchy, relative = membership.split("::")
    assert hierarchy == "0" and relative.endswith("/supervisor"), membership
    parent = (Path("/sys/fs/cgroup") / relative.lstrip("/")).parent
    [group] = parent.glob("aleph-jsonl-*")
    limits = {name: (group / name).read_text().strip() for name in (
        "cpu.max", "memory.max", "memory.swap.max", "pids.max",
    )}
    assert limits == {"cpu.max": "50000 100000", "memory.max": "268435456",
                      "memory.swap.max": "0", "pids.max": "16"}, limits
    members = (group / "cgroup.procs").read_text().splitlines()
    processes = {pid: (Path("/proc") / pid / "comm").read_text().strip() for pid in members}
    [jq_pid] = [pid for pid, name in processes.items() if name == "jq"]
    assert len(processes) > 1, processes
    status = dict(line.split(":", 1) for line in (Path("/proc") / jq_pid / "status").read_text().splitlines())
    controls = {name: status[name].strip() for name in ("NoNewPrivs", "CapEff", "Seccomp")}
    assert controls == {"NoNewPrivs": "1", "CapEff": "0000000000000000", "Seccomp": "2"}, controls
    proof = {"group": str(group), "limits": limits, "processes": processes, "jq_controls": controls}
    (OUTPUT / label / "process-proof.json").write_text(json.dumps(proof, indent=2) + "\n")
    return group


def probe(events, requests, errors):
    workspace = OUTPUT / label / "workspace"
    workspace.mkdir()
    parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    parent.settimeout(5)
    fd = child.fileno()
    process = subprocess.Popen(
        [PROVIDER, "serve", str(GENERATION), str(fd)],
        env={**os.environ, "ALEPH_SANDBOX_OBSERVATIONS": "1", "TMPDIR": str(ROOT / "tmp")},
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors, pass_fds=(fd,),
    )
    child.close()
    writer = None
    group = None
    try:
        def receive():
            frame = event(process.stdout, events)
            print(json.dumps(frame), flush=True)
            return frame

        def request(**fields):
            send(process.stdin, requests, **fields)

        hello = receive()
        assert hello["event"] == "hello" and hello["protocol"] == 5
        assert hello["generation"] == GENERATION and hello["observations"] == "v1"
        request(request="configure", generation=GENERATION, config=CONFIG)
        configured = receive()
        assert configured["event"] == "configured" and configured["generation"] == GENERATION
        assert configured["native"]["platform"] == "linux/bwrap"
        modes = {item["mode"]: item["outcome"] for item in configured["native"]["modes"]}
        assert modes["fixed_jsonl"]["state"] == expected_state, modes
        if label == "ssh":
            assert modes["fixed_jsonl"]["reason"] == "fixed_jsonl_prerequisites", modes

        workspace_fd = os.open(workspace, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            descriptor(parent, 1, workspace_fd)
        finally:
            os.close(workspace_fd)
        request(
            request="execute", id=JOB,
            plan={"mode": "fixed_jsonl", "capabilities": {"max_memory_mb": 256},
                  "root": {"policy_root": str(workspace), "cwd": str(workspace),
                           "fixed_identity": identity(workspace)},
                  "program": "/usr/bin/jq", "args": ARGS, "env": {},
                  "timeout": {"secs": 12, "nanos": 0},
                  "expires_at": {"secs_since_epoch": int(time.time()) + 20, "nanos_since_epoch": 0},
                  "max_output_bytes": 256, "stdin": "none", "stdin_bytes": 0, "live_output": True},
        )

        output = {"stdout": bytearray(), "stderr": bytearray()}
        live = bytearray()
        eof = set()
        ready = False
        wrote = False
        writer_eof = False
        retired = False
        completion = None
        while completion is None:
            frame = receive()
            assert frame["id"] == JOB, frame
            kind = frame["event"]
            stream = frame.get("stream")
            if kind == "ready":
                assert not ready and frame["service_pid"] is None, frame
                ready = True
                writer = fixed_writer(parent)
                group = check_isolated_process(process.pid)
                (OUTPUT / label / "fixture.jsonl").write_bytes(FIXTURE)
                count = os.write(writer, FIXTURE)
                assert count == len(FIXTURE)
                wrote = True
                print(f"fixed_writer_bytes={len(FIXTURE)}", flush=True)
            elif kind in {"live_output", "output"}:
                chunk = base64.b64decode(frame["chunk"], validate=True)
                if kind == "live_output":
                    assert stream == "stdout", frame
                    live.extend(chunk)
                else:
                    output[stream].extend(chunk)
                request(request="output_credit", id=JOB, stream=stream)
                if not writer_eof and live.count(b"\n") == len(EXPECTED):
                    assert [json.loads(line) for line in live.splitlines()] == EXPECTED, live
                    os.close(writer)
                    writer = None
                    writer_eof = True
                    print("fixed_writer_eof=after_live_output", flush=True)
            elif kind == "input_retired":
                if writer is not None:
                    os.close(writer)
                    writer = None
                retired = True
                request(request="input_closed", id=JOB)
            elif kind == "output_eof":
                assert stream not in eof, frame
                eof.add(stream)
            elif kind == "finished":
                completion = frame["completion"]
                (OUTPUT / label / "receipt.json").write_text(json.dumps(frame, indent=2) + "\n")
            else:
                assert kind == "live_pid", frame
        (OUTPUT / label / "stdout.jsonl").write_bytes(output["stdout"])
        (OUTPUT / label / "stderr.bin").write_bytes(output["stderr"])
        (OUTPUT / label / "live.jsonl").write_bytes(live)
        assert eof == {"stdout", "stderr"}, eof
        process.stdin.close()
        code = process.wait(timeout=5)
        assert code == 0, code
        if label == "delegated":
            assert ready and wrote and writer_eof, (ready, wrote, writer_eof, completion)
            assert [json.loads(line) for line in output["stdout"].splitlines()] == EXPECTED, output
            assert not output["stderr"], output
            assert completion["exit_code"] == 0 and completion["error"] is None, completion
            assert completion["spawned"] and completion["reaped"], completion
            assert not completion["drain_incomplete"] and not completion["stopped"], completion
            assert completion["stdout_truncated_bytes"] == completion["stderr_truncated_bytes"] == 0, completion
            assert retired and group is not None and not group.exists(), (retired, group)
            print("fixed_group_removed_after_terminal=true", flush=True)
        else:
            assert not ready and not wrote and not writer_eof and not retired, completion
            assert not completion["spawned"] and not completion["reaped"] and completion["error"], completion
        print(f"{label}_probe=passed", flush=True)
    finally:
        if writer is not None:
            os.close(writer)
        parent.close()
        if process.poll() is None:
            process.kill()
            process.wait(timeout=5)


(OUTPUT / label).mkdir(parents=True)
with (OUTPUT / label / "events.frames").open("xb") as events, \
     (OUTPUT / label / "requests.frames").open("xb") as requests, \
     (OUTPUT / label / "provider.stderr").open("xb") as errors:
    probe(events, requests, errors)
