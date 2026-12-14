#!/usr/bin/env python3
"""Linux Search transport diagnostics using an existing native Cargo JSON build.

Use a matching rustc and the .rlibs named by cargo build --message-format=json.
Isolation needs OpenSSL and loopback access. Pool sends no requests. Optional
--cpuset uses taskset on the probe processes. Always supply a new output path.
"""

import argparse
import csv
import json
import os
import select
import socket
import ssl
import subprocess as sp
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
LIBS = {"isolation": ("reqwest", "tokio", "native_tls"), "pool": ("reqwest", "rayon")}


def dependencies(artifacts, mode):
    libs = {name: set() for name in LIBS[mode]}
    with artifacts.open() as events:
        for event in map(json.loads, events):
            if event.get("reason") != "compiler-artifact":
                continue
            name = event["target"]["name"]
            if name not in libs:
                continue
            if name == "reqwest" and not (
                "reqwest@0.13." in event["package_id"] and "native-tls" in event["features"]
            ):
                continue
            libs[name].update(Path(f) for f in event["filenames"] if f.endswith(".rlib"))
    selected = {}
    for name, files in libs.items():
        if len(files) != 1 or not next(iter(files)).is_file():
            raise ValueError(f"expected one existing {name} rlib from a single native build")
        selected[name] = files.pop().resolve()
    return selected


def build(mode, libs, out, cpuset):
    source = HERE / f"{mode}.rs"
    code = source.read_text()
    if mode == "pool":
        base = (HERE.parents[1] / "src/search/providers/base.rs").read_text()
        body = base.partition("fn build_client() -> Result<reqwest::Client> {")[2]
        builder = body.partition(".map_err(")[0].strip()
        if not builder.endswith(".build()") or builder not in code:
            raise ValueError("pool.rs no longer matches Search build_client()")
    flags = ["--edition=2021", "-C", "debuginfo=0"]
    metadata = {
        "mode": mode,
        "flags": flags,
        "cpuset": cpuset,
        "rlibs": {name: path.name for name, path in libs.items()},
    }
    (out / source.name).write_text(code)
    (out / "build.json").write_text(json.dumps(metadata, indent=2))
    cmd = ["rustc", *flags]
    for name, path in libs.items():
        cmd += ["-L", f"dependency={path.parent}", "--extern", f"{name}={path}"]
    sp.run([*cmd, source.name, "-o", "probe"], cwd=out, check=True)
    prefix = ["taskset", "-c", cpuset] if cpuset else []
    return [*prefix, out / "probe"]


def environment(root):
    return {"PATH": os.environ["PATH"], "HOME": str(root),
            "ALEPH_HOME": str(root / ".aleph"), "TMPDIR": str(root)}


def certificates(root):
    def openssl(*args):
        return sp.check_output(["openssl", *args], cwd=root, text=True).strip()

    key = ["req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes"]
    openssl(*key, "-subj", "/CN=fixture-root", "-keyout", "ca.key", "-x509", "-days", "1",
            "-addext", "basicConstraints=critical,CA:TRUE", "-out", "ca.pem")
    openssl(*key, "-subj", "/CN=localhost", "-keyout", "server.key", "-out", "server.csr")
    (root / "ext").write_text(
        "basicConstraints=CA:FALSE\nsubjectAltName=IP:127.0.0.1,DNS:fixture.invalid\nextendedKeyUsage=serverAuth\n"
    )
    openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-set_serial", "2", "-days", "1", "-extfile", "ext", "-out", "server.pem")
    trust = Path("trust") / (openssl("x509", "-in", "ca.pem", "-hash", "-noout") + ".0")
    (root / trust.parent).mkdir()
    (root / trust).write_bytes((root / "ca.pem").read_bytes())
    return trust


def isolation_trial(probe, root, case):
    trust = certificates(root)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / "server.pem", root / "server.key")
    tls.set_alpn_protocols(["http/1.1"])
    records = []

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_GET(self):
            data = self.headers["X-Fixture"].encode()
            records.append({"port": self.client_address[1], "reused": self.connection.session_reused,
                            "alpn": self.connection.selected_alpn_protocol()})
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *args):
            pass

    env = environment(root)
    env.update(SSL_CERT_DIR=str(root / trust.parent), SSL_CERT_FILE=str(root / "absent.pem"))
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        http.socket = tls.wrap_socket(http.socket, server_side=True)
        thread = threading.Thread(target=http.serve_forever, daemon=True)
        thread.start()
        try:
            proc = sp.run(
                [*probe, str(http.server_port), trust, case],
                cwd=root, env=env, check=False, capture_output=True, text=True, timeout=30,
            )
        finally:
            http.shutdown()
            thread.join()
    return {"case": case, "exit": proc.returncode, "stdout": proc.stdout,
            "stderr": proc.stderr, "connections": records}


def expected_isolation(report):
    case = report["case"]
    records = report["connections"]
    shared = case in ("clone", "pool")
    # Both controls must expose stale trust. Only the HTTP client clone reuses a port.
    return (
        report["exit"] == (101 if shared else 0)
        and (not shared or "shared lazy trust cache" in report["stderr"])
        and report["stdout"].strip() == f"{case}={str(shared).lower()} independent=false next_batch=false"
        and len(records) == (2 if shared else 1)
        and (not shared or (records[0]["port"] == records[1]["port"]) == (case == "pool"))
        and all(not r["reused"] and r["alpn"] == "http/1.1" for r in records)
    )


def check_policy(probe, root):
    trust = certificates(root)
    env = environment(root)
    env.update(SSL_CERT_DIR=str(root / trust.parent), SSL_CERT_FILE=str(root / "absent.pem"))
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / "server.pem", root / "server.key")
    tls.set_alpn_protocols(["http/1.1"])
    names, tunnels, seen = [], [], []
    tls.set_servername_callback(lambda _, name, ctx: names.append(name))

    class Local(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):
            tag = self.path[1:]
            expected = None if tag in ("redirect", "timeout") else f"Bearer synthetic-{tag}"
            if self.headers.get("Authorization") != expected:
                self.send_error(403)
                return
            seen.append((tag, self.client_address[1], self.connection.session_reused,
                         self.connection.selected_alpn_protocol()))
            if tag == "timeout":
                self.connection.settimeout(38)
                self.connection.recv(1)
                return
            transient = tag == "retry" and sum(t == tag for t, *_ in seen) == 1
            self.send_response(503 if transient else 302 if tag == "redirect" else 200)
            if tag == "redirect":
                self.send_header("Location", "/unexpected")
            self.send_header("Content-Length", str(len(tag)))
            self.end_headers()
            self.wfile.write(tag.encode())

    class Tunnel(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_CONNECT(self):
            if self.path != f"fixture.invalid:{http.server_port}":
                self.send_error(403)
                return
            tunnels.append(self.path)
            with socket.create_connection(http.server_address, timeout=5) as target:
                self.send_response(200)
                self.end_headers()
                while True:
                    ready, _, _ = select.select([self.connection, target], [], [], 5)
                    if not ready:
                        return
                    for src in ready:
                        data = src.recv(65536)
                        if not data:
                            return
                        (target if src is self.connection else self.connection).sendall(data)

    with (ThreadingHTTPServer(("127.0.0.1", 0), Local) as http,
          ThreadingHTTPServer(("127.0.0.1", 0), Tunnel) as proxy):
        http.socket = tls.wrap_socket(http.socket, server_side=True)
        for server in (http, proxy):
            threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            timing = sp.check_output([*probe, str(http.server_port), str(proxy.server_port), "policy"],
                                     cwd=root, env=env, timeout=45, text=True)
        finally:
            proxy.shutdown()
            http.shutdown()
    if ([r[0] for r in seen] != ["a", "b", "a", "p", "retry", "retry", "redirect", "timeout"]
            or len({seen[i][1] for i in (0, 1, 3)}) != 3 or seen[0][1] != seen[2][1]
            or any(reused or alpn != "http/1.1" for _, _, reused, alpn in seen)
            or names != ["fixture.invalid"] * 3 + ["wrong.invalid"] or len(tunnels) != 1):
        raise ValueError((seen, names, tunnels))
    return {"requests": seen, "sni": names, "proxy": tunnels, "timing": timing.strip()}


def isolation(probe, out):
    with tempfile.TemporaryDirectory(dir=out) as scratch:
        report = check_policy(probe, Path(scratch))
        (out / "policy.json").write_text(json.dumps(report, indent=2))
    results = []
    for i in range(3):
        for case in ("independent", "clone", "pool"):
            with tempfile.TemporaryDirectory(dir=out) as scratch:
                report = isolation_trial(probe, Path(scratch), case)
            report["matches_expected"] = expected_isolation(report)
            name = f"{i}-{case}"
            (out / f"{name}.json").write_text(json.dumps(report, indent=2))
            print(name, report["stdout"].strip(), report["connections"], flush=True)
            results.append(report["matches_expected"])
    return {"matched": sum(results), "trials": len(results), "controls_confirmed": all(results)}


def pool_result(data, workers):
    rows = [list(map(int, row)) for row in csv.reader(data.splitlines())]
    if len(rows) != 35 or any(len(r) != 6 or r[:2] != [workers, i] for i, r in enumerate(rows)):
        raise ValueError("expected 35 ordered samples for the requested worker count")
    return {"workers": workers, "build_p50_ns": median(r[2] for r in rows[5:]),
            "drop_p50_ns": median(r[5] for r in rows[5:]),
            "peak_delta_kib": max(r[4] - r[3] for r in rows)}


def pool(probe, out):
    trials = []
    for i in range(5):
        for workers in ((1, 2) if i % 2 == 0 else (2, 1)):
            home = out / f"{i}-{workers}"
            home.mkdir()
            data = sp.check_output([*probe, str(workers)], cwd=home, env=environment(home),
                                   text=True, timeout=180)
            (home / "data.csv").write_text(data)
            result = pool_result(data, workers)
            print(i, result, flush=True)
            if result["peak_delta_kib"] > 1024 * 1024:
                raise SystemExit("peak growth exceeded 1 GiB")
            trials.append({"pair": i, **result})
    return {"clients": 100, "warmups": 5, "samples": 30, "trials": trials}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=LIBS)
    parser.add_argument("artifacts", type=Path, help="Cargo JSON lines from a native alephcore build")
    parser.add_argument("evidence", type=Path, help="new evidence directory")
    parser.add_argument("--cpuset", help="CPU list for probe processes, e.g. 0,1")
    args = parser.parse_args()
    out = args.evidence.resolve()
    libs = dependencies(args.artifacts, args.mode)
    out.mkdir(parents=True, mode=0o700)
    probe = build(args.mode, libs, out, args.cpuset)
    summary = isolation(probe, out) if args.mode == "isolation" else pool(probe, out)
    (out / "summary.json").write_text(json.dumps(summary, indent=2))
    if summary.get("controls_confirmed") is False:
        raise SystemExit("unexpected trust or connection behavior. Inspect trial reports")


if __name__ == "__main__":
    main()
