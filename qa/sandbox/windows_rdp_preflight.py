"""Collect a read-only Shell #43 RDP prerequisite receipt from Windows-test."""

import argparse
import base64
from datetime import datetime, timezone
import json
import re
import subprocess

HOST = "Windows-test"
KNOWN_HOSTS = (
    "/Volumes/TBU4/Workspace/Aleph/.superpowers/sdd/"
    "2026-11-30-nsh-panel-s6-cutover/Windows-test.known_hosts"
)
# Administrative inventory may take over a minute on the test VM.
# This does not configure the sandbox Provider or the Shell handshake.
SSH_TIMEOUT = 180

POWERSHELL = r"""
$rows = @(& qwinsta.exe 2>$null)
$queryExit = $LASTEXITCODE
$targets = @($rows | Where-Object { $_ -match '^\s*>?\s*(?:\S+\s+)?zou(?:\s|$)' })
$protocols = @{}
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WTSTransport {
 [DllImport("wtsapi32.dll")] static extern bool WTSQuerySessionInformationW(IntPtr server,int session,int cls,out IntPtr data,out int len);
 [DllImport("wtsapi32.dll")] static extern void WTSFreeMemory(IntPtr data);
 public static int Protocol(int id) {
  IntPtr ptr; int bytes; const int WTSClientProtocolType = 16;
  if(!WTSQuerySessionInformationW(IntPtr.Zero,id,WTSClientProtocolType,out ptr,out bytes)) return -1;
  try {return bytes>=2?Marshal.ReadInt16(ptr):-1;} finally {WTSFreeMemory(ptr);}
 }
}
'@
foreach ($row in $targets) {
    if ($row -match '\bzou\s+([0-9]+)\s+') {
        $id = $Matches[1]
        $protocols[$id] = [WTSTransport]::Protocol([int]$id)
    }
}
[pscustomobject]@{
    remote_utc = [DateTime]::UtcNow.ToString('o')
    observer_session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    system_drive_free_bytes = [IO.DriveInfo]::new($env:SystemDrive).AvailableFreeSpace
    query_exit = $queryExit
    target_rows = $targets
    protocols = $protocols
} | ConvertTo-Json -Compress
"""

TARGET_ROW = re.compile(
    r"^\s*>?\s*(?:(?P<station>\S+)\s+)?zou\s+(?P<id>[0-9]+)\s+"
    r"(?P<state>\S+)(?:\s+.*)?$",
    re.IGNORECASE,
)
RDP_STATION = re.compile(r"rdp-tcp#[0-9]+")


def parse_target_sessions(rows):
    sessions = []
    for row in rows:
        match = TARGET_ROW.fullmatch(row)
        if not match:
            raise ValueError("unrecognized zou session row")
        station = (match["station"] or "").lower()
        state = match["state"].lower()
        if state not in ("active", "disc"):
            raise ValueError("unrecognized zou session state")
        session_id = int(match["id"])
        if session_id == 0 or any(item["id"] == session_id for item in sessions):
            raise ValueError("invalid zou session ID")
        if RDP_STATION.fullmatch(station):
            transport = "rdp"
        elif station == "console":
            transport = "console"
        else:
            transport = "unknown"
        sessions.append({"id": session_id, "transport": transport, "state": state})
    return sessions


def classify_query(stdout):
    result = json.loads(stdout)
    if not isinstance(result, dict):
        raise ValueError("expected a query result object")
    for field in ("observer_session", "system_drive_free_bytes", "query_exit"):
        if type(result.get(field)) is not int or result[field] < 0:
            raise ValueError("invalid query metadata")
    if not isinstance(result.get("remote_utc"), str):
        raise ValueError("missing remote timestamp")
    metadata = {
        field: result[field]
        for field in ("remote_utc", "observer_session", "system_drive_free_bytes", "query_exit")
    }
    if result["query_exit"] != 0:
        return {**metadata, "outcome": "session_query_failed"}
    rows = result.get("target_rows")
    if not isinstance(rows, list) or not all(isinstance(row, str) for row in rows):
        raise ValueError("invalid target rows")
    sessions = parse_target_sessions(rows)
    active = [session for session in sessions if session["state"] == "active"]
    if len(active) > 1:
        outcome = "ambiguous_active_zou_sessions"
    elif not active:
        outcome = "no_active_zou_session"
    else:
        outcome = {
            "rdp": "rdp_candidate",
            "console": "console_active",
            "unknown": "unknown_active_transport",
        }[active[0]["transport"]]
        protocols = result.get("protocols")
        if isinstance(protocols, dict):
            protocol = protocols.get(str(active[0]["id"]))
            if type(protocol) is int:
                metadata["active_protocol"] = protocol
        if outcome == "rdp_candidate" and metadata.get("active_protocol") != 2:
            outcome = "rdp_protocol_unverified"
    return {**metadata, "outcome": outcome, "zou_sessions": sessions}


def ssh_progress(stderr):
    # Never persist paths, key metadata, host banners or command arguments.
    lines = (stderr or b"").splitlines()
    for prefix, phase in (
        (b"debug1: Sending command:", "command_sent"),
        (b"Authenticated to ", "authenticated"),
        (b"debug1: SSH2_MSG_KEXINIT received", "key_exchange"),
        (b"debug1: Remote protocol version ", "protocol_version"),
        (b"debug1: Connection established.", "connected"),
    ):
        if any(line.startswith(prefix) for line in lines):
            return phase
    return "unknown"


def collect():
    receipt = {
        "target": HOST,
        "account": "zou",
        "started_utc": datetime.now(timezone.utc).isoformat(),
        "verified_interactive_context": False,
    }
    encoded = base64.b64encode(POWERSHELL.encode("utf-16le")).decode("ascii")
    command = [
        "ssh", "-T", "-v",
        "-o", f"UserKnownHostsFile={KNOWN_HOSTS}",
        "-o", "StrictHostKeyChecking=yes",
        "-o", "IdentitiesOnly=yes",
        "-o", "BatchMode=yes",
        "-o", "ConnectTimeout=12",
        HOST, "powershell.exe", "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded,
    ]
    try:
        response = subprocess.run(
            command, stdin=subprocess.DEVNULL, capture_output=True, timeout=SSH_TIMEOUT, check=False
        )
    except subprocess.TimeoutExpired as exc:
        return {**receipt, "outcome": "ssh_timeout", "timeout_seconds": SSH_TIMEOUT,
                "ssh_last_observed": ssh_progress(exc.stderr)}
    except OSError:
        return {**receipt, "outcome": "ssh_unavailable"}
    receipt["ssh_exit"] = response.returncode
    if response.returncode == 255:
        reason = "other"
        diagnostics = response.stderr.lower()
        for detail, label in (
            (b"host key verification failed", "host_key_verification"),
            (b"permission denied", "authentication"),
            (b"connection reset", "connection_reset"),
            (b"connection closed", "connection_closed"),
            (b"timed out", "connection_timeout"),
        ):
            if detail in diagnostics:
                reason = label
                break
        return {**receipt, "outcome": "ssh_failed", "ssh_failure": reason,
                "ssh_last_observed": ssh_progress(response.stderr)}
    if response.returncode != 0:
        return {**receipt, "outcome": "remote_command_failed"}
    try:
        return {**receipt, **classify_query(response.stdout)}
    except ValueError:
        return {**receipt, "outcome": "invalid_session_response"}


def main():
    argparse.ArgumentParser(description=__doc__).parse_args()
    receipt = collect()
    print(json.dumps(receipt, sort_keys=True))
    # A successful snapshot is evidence only, including when it reports an RDP candidate.
    return 0 if "zou_sessions" in receipt else 2


if __name__ == "__main__":
    raise SystemExit(main())
