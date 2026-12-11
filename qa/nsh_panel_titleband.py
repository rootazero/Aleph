#!/usr/bin/env python3
"""Capture and inspect the debug macOS Panel WebView's title-band matrix."""

import argparse
from itertools import product
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import time
import uuid

from nsh_panel_gateway import isolated_gateway
from nsh_panel_launcher import collect_process


# Only the default agent's detail must overflow in both sidebar states of the empty fixture.
# Settings also has an inline directory when the sidebar is hidden.
# Each entry contains the route and whether zero overflow makes a middle sample incomplete.
TABS = {
    "chat": ("#/chat", False),
    "overview": ("#/dashboard/overview", False),
    "terminal": ("#/terminal", False),
    "agents": ("#/agents", True),
    "sessions": ("#/dashboard/sessions", False),
    "projects": ("#/projects", False),
    "teams": ("#/teams", False),
    "memory-nebula": ("#/memory", False),
    "settings": ("#/settings", False),
}
MATRIX = set(product(TABS, ("light", "dark"), (True, False), ("rest", "middle")))
MACOS_WINDOW = r"""
import ApplicationServices
import CryptoKit
import Foundation
import ImageIO

if CommandLine.arguments[2] == "pixels" {
    let file = URL(fileURLWithPath: CommandLine.arguments[3])
    guard let windowHeight = Double(CommandLine.arguments[4]), windowHeight.isFinite,
          let viewportHeight = Double(CommandLine.arguments[5]),
          let bandBottom = Double(CommandLine.arguments[6]),
          bandBottom > 0, bandBottom < viewportHeight, viewportHeight <= windowHeight,
          let source = CGImageSourceCreateWithURL(file as CFURL, nil),
          let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
          let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) else { exit(7) }
    let width = image.width, height = image.height
    let scale = Double(height) / windowHeight
    // The WebView reaches the window bottom. Its viewport height excludes the native title bar.
    let bandBottomPx = Double(height) - (viewportHeight - bandBottom) * scale
    let inset = Int(ceil(4 * scale))
    let top = Int(ceil(bandBottomPx)) + inset
    let bottom = height - inset
    let cropWidth = width - 2 * inset
    guard cropWidth > 0, top < bottom else { exit(7) }

    let rowBytes = width * 4
    let format = CGBitmapInfo.byteOrder32Big.rawValue | CGImageAlphaInfo.premultipliedLast.rawValue
    guard let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                                  bytesPerRow: rowBytes, space: colorSpace, bitmapInfo: format),
          let storage = context.data else { exit(7) }
    context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
    let measurement: [String: Any] = withExtendedLifetime(context) {
        let pixels = storage.assumingMemoryBound(to: UInt32.self)
        let opaque = UInt32(bigEndian: 0xff)
        var counts: [UInt32: Int] = [:]
        var opaquePixels = 0
        var hasher = SHA256()
        for y in top..<bottom {
            let start = y * width + inset
            for index in start..<(start + cropWidth) {
                let pixel = pixels[index]
                if pixel & opaque == opaque {
                    counts[pixel, default: 0] += 1
                    opaquePixels += 1
                } else {
                    // Ignore translucent rounded corners in the histogram and theme comparison.
                    pixels[index] = 0
                }
            }
            hasher.update(bufferPointer: UnsafeRawBufferPointer(start: pixels + start, count: cropWidth * 4))
        }
        // Resolve ties consistently if two colours cover the same area.
        guard let dominant = counts.max(by: { lhs, rhs in
            lhs.value == rhs.value ? lhs.key > rhs.key : lhs.value < rhs.value
        })?.key else { exit(7) }
        func rgb(_ pixel: UInt32) -> (Int, Int, Int) {
            let rgba = UInt32(bigEndian: pixel)
            return (Int(rgba >> 24), Int((rgba >> 16) & 255), Int((rgba >> 8) & 255))
        }
        let (red, green, blue) = rgb(dominant)
        let minChannelDelta = 16
        let minDifferingShare = 0.001
        var differingPixels = 0
        for (pixel, count) in counts {
            let (r, g, b) = rgb(pixel)
            if max(abs(r - red), abs(g - green), abs(b - blue)) >= minChannelDelta {
                differingPixels += count
            }
        }
        return ["scale": scale, "bandBottomPx": bandBottomPx,
                "crop": [inset, top, cropWidth, bottom - top], "opaquePixels": opaquePixels,
                "differingPixels": differingPixels,
                "varied": Double(differingPixels) / Double(opaquePixels) >= minDifferingShare,
                "fingerprint": "\(hasher.finalize())"]
    }
    let encoded = try JSONSerialization.data(withJSONObject: measurement)
    print(String(decoding: encoded, as: UTF8.self))
    exit(0)
}

let pid = pid_t(CommandLine.arguments[1])!
func value(_ element: AXUIElement, _ key: String) -> CFTypeRef? {
    var result: CFTypeRef?
    AXUIElementCopyAttributeValue(element, key as CFString, &result)
    return result
}
func descendants(_ element: AXUIElement, depth: Int = 0) -> [AXUIElement] {
    if depth >= 25 { return [] }
    let children = value(element, "AXChildren") as? [AXUIElement] ?? []
    return [element] + children.flatMap { descendants($0, depth: depth + 1) }
}
func labels(_ element: AXUIElement) -> [String] {
    ["AXTitle", "AXDescription"].compactMap { value(element, $0) as? String }
}
func pairingForm() -> (AXUIElement, AXUIElement)? {
    let app = AXUIElementCreateApplication(pid)
    let elements = descendants(app)
    let fields = elements.filter { element in
        let role = value(element, "AXRole") as? String
        return role == "AXTextField" || role == "AXSecureTextField"
    }
    let buttons = elements.filter { element in
        value(element, "AXRole") as? String == "AXButton" && labels(element).contains {
            $0 == "Pair with ticket" || $0 == "Authorize"
        }
    }
    if fields.count == 1, buttons.count == 1 { return (fields[0], buttons[0]) }
    return nil
}
if CommandLine.arguments[2] == "pair" {
    guard AXIsProcessTrusted(), CGPreflightPostEventAccess() else { exit(2) }
    var form: (AXUIElement, AXUIElement)?
    for _ in 0..<150 {
        form = pairingForm()
        if form != nil { break }
        usleep(100_000)
    }
    guard let (field, button) = form, let ticket = readLine(), !ticket.isEmpty else { exit(3) }
    guard AXUIElementSetAttributeValue(field, "AXFocused" as CFString, kCFBooleanTrue) == .success else { exit(4) }
    let keys = Array(ticket.utf16)
    for down in [true, false] {
        guard let event = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: down) else { exit(5) }
        event.keyboardSetUnicodeString(stringLength: keys.count, unicodeString: keys)
        event.postToPid(pid)
    }
    for _ in 0..<50 {
        if value(button, "AXEnabled") as? Bool == true { break }
        usleep(100_000)
    }
    guard value(button, "AXEnabled") as? Bool == true,
          AXUIElementPerformAction(button, kAXPressAction as CFString) == .success else { exit(6) }
    exit(0)
}
let windows = CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
let matches = windows.compactMap { window -> [String: Any]? in
    guard window[kCGWindowOwnerPID as String] as? Int == Int(pid),
          window[kCGWindowLayer as String] as? Int == 0,
          let alpha = window[kCGWindowAlpha as String] as? Double, alpha > 0,
          let id = window[kCGWindowNumber as String] as? Int,
          let bounds = window[kCGWindowBounds as String] as? [String: Double],
          let width = bounds["Width"], let height = bounds["Height"], width > 0, height > 0 else { return nil }
    return ["id": id, "width": width, "height": height,
            "onscreen": window[kCGWindowIsOnscreen as String] as? Bool ?? false]
}
let encoded = try JSONSerialization.data(withJSONObject: matches)
print(String(decoding: encoded, as: UTF8.self))
"""


def pairing_ticket(binary, fixture):
    # Same owner pairing command as qa/nsh_s2_shell/run.py::pairing_ticket.
    result = subprocess.run([binary, "pair", "--user", "u-owner"], cwd=fixture["root"], env=fixture["env"],
                            capture_output=True, text=True, timeout=30)
    match = re.search(r"aleph-bt-[0-9a-f-]{36}", result.stdout)
    if result.returncode or not match:
        raise ValueError("Could not mint a one-time ticket for the isolated gateway")
    return match.group()


def sample_status(payload):
    tab, scheme, expanded, position = key = (payload["tab"], payload["scheme"], payload["expanded"], payload["position"])
    band = payload["band"]
    if payload.get("renderedTab") != tab:
        raise ValueError(f"Missing target page render marker: {key}")
    expected_hash, middle_required = TABS[tab]
    if payload["hash"] != expected_hash or band["sidebarExpanded"] != expanded:
        raise ValueError(f"Route or sidebar mismatch: {key}")
    if position == "rest":
        top = payload.get("scrollTop")
        if type(top) not in (int, float) or top != 0:
            raise ValueError(f"Page did not return to rest: {key}: {top=}")
        if band["overlap"]:
            sidebar = "open" if expanded else "closed"
            raise ValueError(f"{tab} ({scheme}, {sidebar}) controls above y=40: {band['overlap']}")
    if position == "middle":
        top, maximum = payload.get("scrollTop"), payload.get("scrollMax")
        if (type(top) not in (int, float) or type(maximum) not in (int, float)
                or not 0 <= top <= maximum < float("inf")):
            raise ValueError(f"Invalid scroll measurements: {key}: {top=}, {maximum=}")
        if maximum == 0:
            return "incomplete" if middle_required else "N/A"
        if not 0 < top < maximum:
            raise ValueError(f"Page did not scroll to the middle: {key}: {top=}, {maximum=}")
    return "pass"


def matrix_verdict(samples, failures, readiness_incomplete=None):
    if failures:
        return 1, None
    if readiness_incomplete:
        return 1, f"INCOMPLETE {readiness_incomplete}"
    incomplete = sum(sample["status"] == "incomplete" for sample in samples)
    if incomplete:
        return 1, f"INCOMPLETE {incomplete} required middle captures had no scrollable content"
    skipped = sum(sample["status"] == "N/A" for sample in samples)
    return 0, f"PASS {len(samples) - skipped} applicable captures ({skipped} N/A); all stationary samples have zero foreign title-band controls"


def content_pixels(helper, pid, screenshot, window_height, payload):
    rect = payload.get("band", {}).get("rect", {})
    y, height = rect.get("y"), rect.get("height")
    viewport_height = payload.get("viewportHeight")
    if any(type(value) not in (int, float) for value in (y, height, viewport_height)):
        raise ValueError("missing viewport height or title band bounds")
    result = subprocess.run([helper, str(pid), "pixels", screenshot, str(window_height),
                             str(viewport_height), str(y + height)], capture_output=True, text=True, timeout=5)
    if result.returncode:
        raise ValueError(f"could not measure content pixels and geometry (exit {result.returncode})")
    return json.loads(result.stdout)


class TitleBandCapture:
    def __init__(self, output, helper, gateway_binary, gateway_fixture):
        self.output = output
        self.helper = helper
        self.gateway_binary = gateway_binary
        self.gateway_fixture = gateway_fixture
        self.window = None
        self.samples = []
        self.seen = set()
        self.content_measurements = {}
        self.failures = []
        self.readiness_incomplete = None
        self.complete = False
        self.paired = False

    def check_content_pixels(self, key, pixels):
        if not pixels["varied"]:
            raise ValueError("insufficient content pixel variation below the title band "
                             f"({pixels['differingPixels']}/{pixels['opaquePixels']} pixels)")
        tab, scheme, expanded, position = key
        other_scheme = "dark" if scheme == "light" else "light"
        other = self.content_measurements.get((tab, other_scheme, expanded, position))
        if other is not None:
            sidebar = "open" if expanded else "closed"
            pair = f"{tab}/{sidebar}/{position}"
            if pixels["crop"] != other["crop"]:
                raise ValueError(f"mismatched light and dark content crops for {pair} "
                                 f"({other_scheme} {other['crop']}, {scheme} {pixels['crop']})")
            if pixels["fingerprint"] == other["fingerprint"]:
                raise ValueError(f"identical light and dark content pixels for {pair}")
        self.content_measurements[key] = pixels

    def event(self, pid, event):
        kind, payload = event["kind"], event["payload"]
        if kind == "title-band-ready":
            return
        if kind == "title-band-pairing":
            ticket = pairing_ticket(self.gateway_binary, self.gateway_fixture)
            result = subprocess.run([self.helper, str(pid), "pair"], input=ticket + "\n", capture_output=True,
                                    text=True, timeout=25)
            if result.returncode:
                raise ValueError(f"WebView AX pairing form submission failed (exit {result.returncode})")
            print(f"pairing_submitted=true credential_length={len(ticket)}", flush=True)
            return
        if kind == "title-band-mounted":
            result = subprocess.run([self.helper, str(pid), "window"], capture_output=True, text=True,
                                    timeout=5, check=True)
            windows = json.loads(result.stdout)
            visible = (window for window in windows if window["onscreen"])
            self.window = max(visible, key=lambda window: window["width"] * window["height"], default=None)
            if self.window is None:
                raise ValueError(f"No on-screen Shell window for PID {pid}")
            self.paired = True
            print(f"paired=true window={self.window['id']} pid={pid}", flush=True)
            return
        if kind == "title-band-error":
            self.failures.append(payload["message"])
            return
        if kind == "title-band-incomplete":
            self.readiness_incomplete = payload["message"]
            return
        if kind == "title-band-complete":
            self.complete = True
            return
        if kind != "title-band-sample":
            return

        tab, scheme, expanded, position = key = (payload["tab"], payload["scheme"], payload["expanded"], payload["position"])
        if key not in MATRIX or key in self.seen:
            self.failures.append(f"Unexpected or duplicate sample: {key}")
            return
        self.seen.add(key)
        sidebar = "open" if expanded else "closed"
        name = f"web-{tab}-{scheme}-sidebar-{sidebar}-{position}.png"
        try:
            status = sample_status(payload)
        except ValueError as error:
            self.failures.append(str(error))
            status = "fail"

        if not self.paired:
            raise ValueError("A title band sample arrived before the paired Chat marker")
        started = time.monotonic()
        screenshot = self.output / name
        result = subprocess.run(["/usr/sbin/screencapture", "-x", "-o", "-l", str(self.window["id"]), screenshot],
                                capture_output=True, text=True, timeout=5)
        elapsed_ms = round((time.monotonic() - started) * 1000)
        sample = payload | {"screenshot": name, "capture_ms": elapsed_ms}
        if result.returncode or not screenshot.is_file() or screenshot.stat().st_size <= 8:
            self.failures.append(f"{name}: capture failed ({result.returncode}): {result.stderr.strip()}")
            status = "fail"
        elif elapsed_ms >= 1600:
            self.failures.append(f"{name}: elapsed {elapsed_ms} ms exceeded the capture window")
            status = "fail"
        else:
            try:
                pixels = content_pixels(self.helper, pid, screenshot, self.window["height"], payload)
                sample["contentPixels"] = pixels
                self.check_content_pixels(key, pixels)
            except ValueError as error:
                self.failures.append(f"{name}: {error}")
                status = "fail"
        self.samples.append(sample | {"status": status})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gateway", type=Path, default=Path("target/debug/aleph-server"))
    parser.add_argument("--panel-web-dir", type=Path, help="Serve this packaged Panel from the isolated Gateway")
    parser.add_argument("--shell", type=Path, default=Path("target/debug/aleph-nsh-shell"))
    parser.add_argument("--output", type=Path, required=True, help="Dedicated directory for screenshots and JSON evidence")
    parser.add_argument("--timeout", type=float, default=220)
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    shell = args.shell.resolve()
    document = None
    capture = None

    def terminate(signum, _frame):
        raise SystemExit(128 + signum)

    signal.signal(signal.SIGTERM, terminate)
    try:
        with tempfile.TemporaryDirectory(prefix="aleph-titleband-", dir="/tmp") as directory:
            root = Path(directory)
            source = root / "window.swift"
            source.write_text(MACOS_WINDOW)
            helper = root / "macos-window"
            subprocess.run(["/usr/bin/swiftc", source, "-o", helper], check=True)
            gateway_fixture = {}
            gateway_binary = args.gateway.resolve()
            capture = TitleBandCapture(output, helper, gateway_binary, gateway_fixture)
            home = root / "home"
            data = root / "data"
            home.mkdir()
            data.mkdir()
            panel_web_dir = args.panel_web_dir.resolve() if args.panel_web_dir is not None else None
            with isolated_gateway(gateway_binary, output / "gateway", fixture=gateway_fixture,
                                  panel_web_dir=panel_web_dir) as receipt:
                gateway = json.loads(receipt.read_text())
                run_id, nonce = uuid.uuid4().hex, os.urandom(32).hex()
                env = {
                    "HOME": str(home), "ALEPH_HOME": str(data), "TMPDIR": str(root),
                    "ALEPH_NSH_QA_URL": gateway["url"], "ALEPH_NSH_QA_NONCE": nonce,
                    "ALEPH_PANEL_QA_RUN_ID": run_id, "ALEPH_PANEL_QA_MESSAGE": "qa:title-band:v1",
                }
                document = collect_process([str(shell)], Path(__file__).resolve().parent.parent, env, run_id, nonce,
                                           "nsh", gateway, output / "webview", args.timeout, on_event=capture.event)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        if capture is None:
            parser.exit(1, f"{error}\n")
        capture.failures.append(str(error))

    if not capture.readiness_incomplete and (not capture.complete or capture.seen != MATRIX):
        capture.failures.append(f"Incomplete screenshot matrix: {len(capture.seen)}/{len(MATRIX)} samples")
    if document:
        (output / "webview-runtime.json").write_text(json.dumps(document, indent=2) + "\n")
        if document["direct_child"] != {"exit_code": 0, "forced": False} or document["capture"]["cleanup_error"]:
            capture.failures.append(f"WebView termination: {document['direct_child']}; {document['capture']['cleanup_error']}")
    evidence = {"samples": capture.samples, "failures": capture.failures}
    if capture.readiness_incomplete:
        evidence["readiness_incomplete"] = capture.readiness_incomplete
    (output / "title-band.json").write_text(json.dumps(evidence, indent=2, ensure_ascii=False) + "\n")
    for failure in capture.failures:
        print(f"FAIL {failure}")
    for sample in capture.samples:
        if sample["status"] in ("N/A", "incomplete"):
            print(f"{sample['status']} {sample['screenshot']}")
    result, verdict = matrix_verdict(capture.samples, capture.failures, capture.readiness_incomplete)
    if verdict:
        print(verdict)
    return result


if __name__ == "__main__":
    raise SystemExit(main())
