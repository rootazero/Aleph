import Cocoa
import Metal
import ScreenCaptureKit
import Vision

func matchesButtonRole(_ actual: String, _ expected: String?, _ observed: String?) -> Bool {
    guard actual == "AXButton" || actual == "AXRadioButton" else { return false }
    let exact = actual == "AXButton" ? "Button" : "AXRadioButton"
    return expected == exact && observed == exact
}

#if !BUTTON_TEST
// Chrome may emulate document focus. Retain app deactivation across probe requests.
@MainActor private final class FocusLatch: NSObject {
    var pid: pid_t = 0
    var lost = false

    @objc func deactivated(_ notification: Notification) {
        if let app = notification.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication,
           app.processIdentifier == pid { lost = true }
    }
}

// Mouse events require a fresh window hit test. Keys stay PID-directed.
@available(macOS 14, *)
@main struct AdaptiveProbe {
    static func main() async throws {
        let focus = FocusLatch()
        NSWorkspace.shared.notificationCenter.addObserver(focus, selector: #selector(FocusLatch.deactivated(_:)),
            name: NSWorkspace.didDeactivateApplicationNotification, object: nil)
        var window: SCWindow?
        var pid: pid_t = 0
        var down = false
        var cell: (editor: AXUIElement, window: AXUIElement, pane: AXUIElement, label: String)?
        var nativeScale: Int?
        func fail(_ reason: String) -> Never { write(["error": reason]); exit(2) }
        func focusedFrame(_ w: SCWindow) -> CGRect {
            guard !focus.lost, NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], 0) as? [[String:Any]],
                  let first = list.first(where: { $0[kCGWindowLayer as String] as? Int == 0 }),
                  first[kCGWindowNumber as String] as? CGWindowID == w.windowID,
                  first[kCGWindowOwnerPID as String] as? pid_t == pid,
                  let bounds = first[kCGWindowBounds as String] as? NSDictionary,
                  let frame = CGRect(dictionaryRepresentation: bounds) else { fail("test window lost focus or moved") }
            return frame
        }
        func focused(at point: CGPoint? = nil) -> SCWindow {
            guard let w = window, focusedFrame(w) == w.frame else { fail("test window lost focus or moved") }
            if let point {
                // Quartz and AppKit use opposite Y axes relative to the primary screen.
                guard let primary = NSScreen.screens.first else { fail("missing primary screen") }
                let location = NSPoint(x: point.x, y: primary.frame.maxY - point.y)
                guard NSWindow.windowNumber(at: location, belowWindowWithWindowNumber: 0) == Int(w.windowID)
                else { fail("input window covered") }
            }
            return w
        }
        // Do not block the main run loop while waiting for the next command.
        func nextLine() async -> String? {
            await withCheckedContinuation { continuation in
                DispatchQueue.global().async { continuation.resume(returning: readLine()) }
            }
        }
        while let line = await nextLine() {
            let cmd = try JSONSerialization.jsonObject(with: Data(line.utf8)) as! [String:Any]
            let action = cmd["action"] as! String
            if action == "ocr" {
                let request = VNRecognizeTextRequest()
                request.recognitionLanguages = ["zh-Hans", "en-US"]
                request.usesLanguageCorrection = false
                let data = Data(base64Encoded: cmd["png"] as! String)!
                try VNImageRequestHandler(data: data).perform([request])
                write(["text": (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }.joined()])
                continue
            }
            if action == "preflight" {
                guard let gpu = MTLCreateSystemDefaultDevice() else { fail("Metal unavailable") }
                guard CGPreflightScreenCaptureAccess(), CGPreflightPostEventAccess(), AXIsProcessTrusted() else {
                    fail("missing screen recording, input or accessibility permission")
                }
                write(["metal": gpu.name]); continue
            }
            if action == "attach" {
                cell = nil
                let target = cmd["pid"] as! pid_t
                guard target != pid else { fail("test process already attached") }
                pid = target
                let native = cmd["native"] as? Bool == true
                let minWidth: CGFloat = cmd["minWidth"] as? Int == 390 ? 390 : 640
                var attempted = false
                var readyWindowID: CGWindowID?
                focus.pid = pid; focus.lost = false
                for _ in 0..<100 {
                    guard !focus.lost else { fail("test process lost focus") }
                    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], 0) as? [[String:Any]]
                    let ready = list?.filter { row in
                        guard row[kCGWindowOwnerPID as String] as? pid_t == pid,
                              row[kCGWindowLayer as String] as? Int == 0,
                              let bounds = row[kCGWindowBounds as String] as? NSDictionary,
                              let frame = CGRect(dictionaryRepresentation: bounds) else { return false }
                        return frame.width >= minWidth && frame.height > 0
                    }
                    if readyWindowID != nil, ready?.count != 1 { fail("test window changed during attach") }
                    if ready?.count == 1 {
                        if native {
                            guard let id = ready?.first?[kCGWindowNumber as String] as? CGWindowID,
                                  readyWindowID == nil || readyWindowID == id else { fail("test window changed during attach") }
                            readyWindowID = id
                        }
                        if NSWorkspace.shared.frontmostApplication?.processIdentifier == pid { break }
                        if native, !attempted, let fixture = NSRunningApplication(processIdentifier: pid) {
                            attempted = true
                            fixture.activate(options: [.activateAllWindows])
                            AXUIElementSetAttributeValue(AXUIElementCreateApplication(pid), "AXFrontmost" as CFString, kCFBooleanTrue)
                        }
                    }
                    await pauseMs(100)
                }
                guard !focus.lost, NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else { fail("test process did not become active") }
                func ownedWindow() async throws -> SCWindow {
                    let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
                    let owned = content.windows.filter { $0.owningApplication?.processID == pid && $0.windowLayer == 0 && $0.frame.width >= minWidth }
                    guard owned.count == 1, content.displays.contains(where: { $0.frame.contains(owned[0].frame) }) else { fail("ambiguous test window or clipped frame") }
                    return owned[0]
                }
                var candidate = try await ownedWindow()
                nativeScale = nil
                if native {
                    guard candidate.windowID == readyWindowID else { fail("test window changed during attach") }
                    // A skewed snapshot cannot be either endpoint of a matching pair.
                    var aligned = focusedFrame(candidate) == candidate.frame
                    let initialScale = SCContentFilter(desktopIndependentWindow: candidate).pointPixelScale
                    // The launch border can persist across several matching snapshots.
                    var matching = 0
                    var stable = false
                    for _ in 0..<24 {
                        await pauseMs(50)
                        let next = try await ownedWindow()
                        guard next.windowID == candidate.windowID else { fail("test window changed during attach") }
                        let nextAligned = focusedFrame(next) == next.frame
                        guard SCContentFilter(desktopIndependentWindow: next).pointPixelScale == initialScale
                        else { fail("window pixel scale changed") }
                        matching = aligned && nextAligned && candidate.frame == next.frame ? matching + 1 : 0
                        aligned = nextAligned
                        stable = matching >= 6
                        candidate = next
                        if stable { break }
                    }
                    guard stable, let scale = Int(exactly: initialScale),
                          scale > 0 else { fail("unstable frame or unsupported pixel scale") }
                    nativeScale = scale
                }
                window = candidate; down = false
                let frame = focused().frame
                let size = [Int(frame.width), Int(frame.height)]
                var geometry: [String:Any] = ["size": size]
                if let scale = nativeScale {
                    geometry["pixel_scale"] = scale
                    geometry["pixel_size"] = size.map { $0 * scale }
                }
                write(geometry)
                continue
            }
            let w = focused()
            let app = AXUIElementCreateApplication(pid)
            func axRow(_ node: AXUIElement) -> [String:Any]? {
                func text(_ key: String) -> String { attribute(node, key) as? String ?? "" }
                var point = CGPoint.zero, extent = CGSize.zero
                guard let pos = attribute(node, "AXPosition"), let size = attribute(node, "AXSize"),
                      AXValueGetValue(pos as! AXValue, .cgPoint, &point),
                      AXValueGetValue(size as! AXValue, .cgSize, &extent) else { return nil }
                let role = text("AXRole")
                let name = ["AXTitle", "AXDescription", "AXValue"].map(text).first { !$0.isEmpty } ?? ""
                let bounds = [point.x - w.frame.minX, point.y - w.frame.minY, extent.width, extent.height].map { Int($0.rounded()) }
                return ["name":name, "id":text("AXIdentifier"), "bounds":bounds,
                        "role":["AXButton":"Button", "AXTextField":"Edit", "AXTextArea":"Edit"][role] ?? role]
            }
            func matchesButton(_ node: AXUIElement, _ expected: [String:Any]) -> Bool {
                var current = node
                for _ in 0...40 {
                    var owner: pid_t = 0
                    guard AXUIElementGetPid(current, &owner) == .success, owner == pid,
                          let role = attribute(current, "AXRole") as? String else { return false }
                    if role == "AXButton" || role == "AXRadioButton" {
                        guard let row = axRow(current), let name = expected["name"] as? String,
                              let bounds = expected["bounds"] as? [Int] else { return false }
                        return matchesButtonRole(role, expected["role"] as? String, row["role"] as? String)
                            && row["name"] as? String == name && row["bounds"] as? [Int] == bounds
                    }
                    guard role != "AXWindow", let parent = attribute(current, "AXParent") else { return false }
                    current = parent as! AXUIElement
                }
                return false
            }
            func cellWindow(_ node: AXUIElement) -> (editor: AXUIElement, window: AXUIElement, pane: AXUIElement, label: String) {
                guard attribute(node, "AXRole") as? String == "AXTextField",
                      attribute(node, "AXDescription") as? String == "A 1" else { fail("wrong cell editor") }
                var current = node
                var sheet: (AXUIElement, String)?
                for _ in 0...40 {
                    var owner: pid_t = 0
                    guard AXUIElementGetPid(current, &owner) == .success, owner == pid else { fail("cell process changed") }
                    if attribute(current, "AXIdentifier") as? String == "panel-workspace-pane" {
                        guard sheet == nil, let label = attribute(current, "AXDescription") as? String
                        else { fail("wrong sheet") }
                        sheet = (current, label)
                    }
                    if attribute(current, "AXRole") as? String == "AXWindow" {
                        guard let (pane, label) = sheet, let active = attribute(app, "AXFocusedWindow"), CFEqual(active, current)
                        else { fail("cell window changed") }
                        return (node, current, pane, label)
                    }
                    guard let parent = attribute(current, "AXParent") else { break }
                    current = parent as! AXUIElement
                }
                fail("missing cell window")
            }
            func bindCell(_ node: AXUIElement) {
                let target = cellWindow(node)
                guard target.label == "sample-sheet" ||
                      (cmd["legacySheet"] as? Bool == true && ["表格", "Sheets"].contains(target.label))
                else { fail("wrong sheet") }
                cell = target
            }
            func checkCell() {
                guard let (editor, window, pane, label) = cell, let element = attribute(app, "AXFocusedUIElement")
                else { fail("cell editor lost focus") }
                let node = element as! AXUIElement
                let current = cellWindow(node)
                guard CFEqual(editor, node), CFEqual(window, current.window),
                      CFEqual(pane, current.pane), label == current.label else { fail("cell editor replaced") }
            }
            switch action {
            case "check": break
            case "native-window":
                guard let scale = nativeScale, SCContentFilter(desktopIndependentWindow: w).pointPixelScale == Float(scale)
                else { fail("window pixel scale changed") }
                write(["window": w.windowID, "origin": [w.frame.minX, w.frame.minY]])
                continue
            case "screen":
                let config = SCStreamConfiguration()
                let filter = SCContentFilter(desktopIndependentWindow: w)
                let scale = nativeScale ?? 1
                if nativeScale != nil, filter.pointPixelScale != Float(scale) { fail("window pixel scale changed") }
                let width = Int(w.frame.width), height = Int(w.frame.height)
                config.width = width * scale; config.height = height * scale; config.showsCursor = false
                var image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
                _ = focused()
                guard image.width == config.width, image.height == config.height else { fail("unexpected capture size") }
                if let region = cmd["region"] {
                    guard nativeScale != nil, let r = region as? [Int], r.count == 4,
                          r[0] >= 0, r[1] >= 0, r[2] > 0, r[3] > 0,
                          r[0] <= width - r[2], r[1] <= height - r[3] else { fail("invalid capture region") }
                    let rect = CGRect(x: r[0] * scale, y: r[1] * scale, width: r[2] * scale, height: r[3] * scale)
                    guard let crop = image.cropping(to: rect) else { fail("capture crop failed") }
                    image = crop
                }
                let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])!
                write(["png": png.base64EncodedString()]); continue
            case "tree":
                var rows = [[String:Any]]()
                func visit(_ node: AXUIElement, _ depth: Int) {
                    if depth > 40 { return }
                    if let row = axRow(node) { rows.append(row) }
                    for child in attribute(node, "AXChildren") as? [AXUIElement] ?? [] { visit(child, depth + 1) }
                }
                guard let root = attribute(app, "AXFocusedWindow") else { fail("missing AX window") }
                visit(root as! AXUIElement, 0)
                _ = focused(); write(["rows": rows]); continue
            case "mouse":
                let x = cmd["x"] as! Int, y = cmd["y"] as! Int
                let point = CGPoint(x: w.frame.minX + CGFloat(x), y: w.frame.minY + CGFloat(y))
                guard w.frame.contains(point) else { fail("input outside window") }
                _ = focused(at: point)
                var node: AXUIElement?, owner: pid_t = 0
                guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(point.x), Float(point.y), &node) == .success,
                      let node, AXUIElementGetPid(node, &owner) == .success, owner == pid else { fail("input target changed") }
                let kind = cmd["kind"] as! Int
                if kind == 513 {
                    cell = nil
                    if cmd["cell"] as? Bool == true { bindCell(node) }
                }
                if let button = cmd["button"] {
                    guard kind == 513, let expected = button as? [String:Any],
                          matchesButton(node, expected) else { fail("AX button changed") }
                }
                let type: CGEventType = kind == 513 ? .leftMouseDown : kind == 514 ? .leftMouseUp : down ? .leftMouseDragged : .mouseMoved
                guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point, mouseButton: .left) else { fail("mouse unavailable") }
                event.setIntegerValueField(.mouseEventClickState, value: 1)
                _ = focused(at: point); event.post(tap: .cghidEventTap)
                down = type == .leftMouseDown || type == .leftMouseDragged
            case "key":
                for press in [true, false] {
                    let event = CGEvent(keyboardEventSource: nil, virtualKey: cmd["code"] as! CGKeyCode, keyDown: press)!
                    event.flags = []
                    if press { checkCell() }
                    _ = focused(); event.postToPid(pid)
                }
            default: fail("unknown command")
            }
            _ = focused(); write(["down": down])
        }
    }
}
#endif
