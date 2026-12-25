"""Run two isolated Cores together, then optionally exercise the macOS and Web panels."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Barrier

QA = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(QA))
import auto_mode_gateway
from standalone_desktop_ipc import tcp_listeners


def approvals(args, server, out):
    from desktop_approval import run

    def web():
        for name, options in (
            ("cancel", ["--approval-action", "cancel"]),
            ("revoke", ["--approval-action", "allow-session"]),
            ("allow", []), ("deny", ["--deny-approval"]),
        ):
            subprocess.run([sys.executable, "-B", QA / "nsh_s2_shell/run.py",
                            "--server", server, "--web-only", "--web", args.web,
                            "--node-modules", args.node_modules, "--viewport-width", "1100",
                            "--approval-only", "--out", out / "web" / name, *options], check=True)

    with ThreadPoolExecutor(max_workers=2) as pool:
        jobs = [pool.submit(web), pool.submit(run, server, args.shell.resolve(), args.winlist.resolve(), out / "desktop")]
        for job in jobs:
            job.result()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--shell", type=Path, help="also run the macOS and Web panels")
    parser.add_argument("--approvals", action="store_true", help="also test four decisions on both Panels")
    for name in ("web", "winlist", "node-modules"):
        parser.add_argument("--" + name, type=Path)
    args = parser.parse_args()
    if not __debug__:
        parser.error("checks require Python assertions")
    if args.approvals and not args.shell:
        parser.error("--approvals requires --shell")
    if args.shell and not all((args.web, args.winlist, args.node_modules)):
        parser.error("--shell requires --web, --winlist and --node-modules")
    server = args.server.resolve(strict=True)
    out = args.out.resolve()
    out.mkdir(parents=True)
    ready = Barrier(2, timeout=90)
    channels = {}

    def exercise(name):
        def joined(pid, home, port):
            listeners = tcp_listeners(pid)
            if name == "desktop":
                assert not listeners, listeners
            else:
                assert any(f":{port} " in line for line in listeners), listeners
            channels[name] = dict(pid=pid, home=str(home), listeners=listeners)
            ready.wait()

        try:
            auto_mode_gateway.run(server, out / name, False, True,
                                  web=name == "gateway", on_ready=joined)
        except BaseException:
            ready.abort()
            raise

    # Only socket files need a trusted parent on macOS. Keep fixtures in the checkout.
    socket_base = (subprocess.check_output(["getconf", "DARWIN_USER_TEMP_DIR"], text=True).strip()
                   if sys.platform == "darwin" else None)
    with (tempfile.TemporaryDirectory(dir=QA.parent, prefix="q") as root,
          tempfile.TemporaryDirectory(dir=socket_base, prefix="ipc-") as ipc):
        os.environ["ALEPH_QA_IPC_DIR"] = ipc
        tempfile.tempdir = root
        os.environ.update(TMPDIR=root, ALEPH_QA_TMPDIR=root)
        with ThreadPoolExecutor(max_workers=2) as pool:
            futures = [pool.submit(exercise, name) for name in ("desktop", "gateway")]
            for job in futures:
                job.result()
        for key in ("home", "pid"):
            assert len({c[key] for c in channels.values()}) == 2
        (out / "channels.json").write_text(json.dumps(channels, indent=2), encoding="utf-8")
        if args.approvals:
            approvals(args, server, out / "approvals")
        if args.shell:
            subprocess.run([sys.executable, "-B", QA / "nsh_s3_chat/run.py",
                            "--server", server, "--shell", args.shell, "--web", args.web,
                            "--winlist", args.winlist, "--node-modules", args.node_modules,
                            "--out", out / "panels", "--rich"], check=True)


if __name__ == "__main__":
    main()
