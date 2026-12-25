// Observe the fixture's real window without requesting screen recording.
import AppKit
import ApplicationServices

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func attr(_ node: AXUIElement, _ key: String) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(node, key as CFString, &value) == .success else { return nil }
    return value
}

func rect(_ node: AXUIElement) -> CGRect? {
    var point = CGPoint.zero, size = CGSize.zero
    guard let p = attr(node, kAXPositionAttribute), CFGetTypeID(p) == AXValueGetTypeID(),
          let s = attr(node, kAXSizeAttribute), CFGetTypeID(s) == AXValueGetTypeID(),
          AXValueGetValue(p as! AXValue, .cgPoint, &point), AXValueGetValue(s as! AXValue, .cgSize, &size)
    else { return nil }
    return CGRect(origin: point, size: size)
}

let args = CommandLine.arguments
guard args.count >= 4, let pid = pid_t(args[1]), pid > 0,
      let app = NSRunningApplication(processIdentifier: pid), app.executableURL?.path == args[2],
      app.executableURL?.lastPathComponent == "aleph-nsh-shell", AXIsProcessTrusted(),
      let session = CGSessionCopyCurrentDictionary() as? [String: Any],
      session[kCGSessionOnConsoleKey as String] as? Bool == true,
      session["CGSSessionScreenIsLocked"] as? Bool != true
else { fail("Missing owned process, console or AX permission") }
let ax = AXUIElementCreateApplication(pid)
if args[3] == "activate" {
    app.unhide()
    app.activate(options: [.activateAllWindows])
    AXUIElementSetAttributeValue(ax, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    if let target = (attr(ax, kAXWindowsAttribute) as? [AXUIElement])?.first(where: { attr($0, kAXTitleAttribute) as? String == "Aleph" }) {
        AXUIElementPerformAction(target, kAXRaiseAction as CFString)
    }
    RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.6))
}
guard let windows = attr(ax, kAXWindowsAttribute) as? [AXUIElement],
      let window = windows.first(where: { attr($0, kAXTitleAttribute) as? String == "Aleph" }),
      let frame = rect(window), let info = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]],
      let owned = info.first(where: { row in
          guard row[kCGWindowOwnerPID as String] as? Int32 == pid, row[kCGWindowLayer as String] as? Int == 0,
                let raw = row[kCGWindowBounds as String] as? [String: Any] else { return false }
          guard let actual = CGRect(dictionaryRepresentation: raw as CFDictionary) else { return false }
          return abs(actual.minX - frame.minX) <= 1 && abs(actual.maxX - frame.maxX) <= 1 &&
                 abs(actual.minY - frame.minY) <= 1 && abs(actual.maxY - frame.maxY) <= 1
      }), let id = owned[kCGWindowNumber as String] as? Int else {
    let titles = (attr(ax, kAXWindowsAttribute) as? [AXUIElement] ?? []).map { [String(describing: attr($0, kAXTitleAttribute)), String(describing: rect($0))] }
    let ownedBounds = (CGWindowListCopyWindowInfo(.optionAll, kCGNullWindowID) as? [[String: Any]] ?? []).filter { $0[kCGWindowOwnerPID as String] as? Int32 == pid && $0[kCGWindowLayer as String] as? Int == 0 }.map { [String(describing: $0[kCGWindowIsOnscreen as String]), String(describing: $0[kCGWindowBounds as String])] }
    fail("No visible Aleph window: \(titles) CG: \(ownedBounds)")
}
var result: [String: Any] = ["pid": pid, "id": id, "name": "Aleph", "onscreen": true, "width": frame.width,
                             "height": frame.height, "origin": [frame.minX, frame.minY], "executable": args[2],
                             "scale": NSScreen.main?.backingScaleFactor ?? 1]
func visit(_ node: AXUIElement, depth: Int, action: (AXUIElement, [String]) -> Bool) -> Bool {
    if depth > 24 { return false }
    let labels = [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute, kAXIdentifierAttribute, kAXPlaceholderValueAttribute]
        .compactMap { attr(node, $0) as? String }.filter { !$0.isEmpty }
    if action(node, labels) { return true }
    for child in attr(node, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
        if visit(child, depth: depth + 1, action: action) { return true }
    }
    return false
}
func post(_ event: CGEvent?) {
    guard let event, CGPreflightPostEventAccess(), !app.isTerminated,
          NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else { fail("No foreground fixture") }
    if event.type == .mouseMoved || event.type == .leftMouseUp {
        result["event_ms"] = Double(DispatchTime.now().uptimeNanoseconds) / 1_000_000
    }
    if event.type == .keyDown || event.type == .keyUp {
        event.postToPid(pid)
        return
    }
    var target: AXUIElement?
    let point = event.location
    var owner: pid_t = 0
    guard frame.contains(point),
          AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(point.x), Float(point.y), &target) == .success,
          let target, AXUIElementGetPid(target, &owner) == .success, owner == pid else { fail("Point not owned by fixture") }
    event.post(tap: .cghidEventTap)
}
func requireForeground() {
    guard !app.isTerminated, NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
          NSRunningApplication(processIdentifier: pid)?.executableURL?.path == args[2] else {
        fail("Lost foreground fixture")
    }
}
if !["window", "activate"].contains(args[3]) { requireForeground() }
switch args[3] {
case "window": break
case "activate":
    AXUIElementPerformAction(window, kAXRaiseAction as CFString)
case "snapshot":
    var rows = [[String: Any]]()
    _ = visit(window, depth: 0) { element, labels in
        if !labels.isEmpty, let box = rect(element) {
            rows.append(["role": attr(element, kAXRoleAttribute) as? String ?? "", "labels": labels,
                         "bounds": [box.minX - frame.minX, box.minY - frame.minY, box.width, box.height]])
        }
        return false
    }
    result["rows"] = rows
case "size":
    guard args.count == 6, let w = Double(args[4]), let h = Double(args[5]) else { fail("Expected width and height") }
    var size = CGSize(width: w, height: h)
    guard let value = AXValueCreate(.cgSize, &size),
          AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, value) == .success else { fail("Resize failed") }
case "press", "reverse":
    guard args.count == 5, visit(window, depth: 0, action: { element, labels in
        guard labels.contains(args[4]), let start = rect(element),
              AXUIElementPerformAction(element, kAXPressAction as CFString) == .success else { return false }
        if args[3] == "reverse" {
            var xs = [start.minX - frame.minX]
            for _ in 0..<40 {
                usleep(5000)
                guard let box = rect(element) else { break }
                xs.append(box.minX - frame.minX)
                if abs(box.minX - start.minX) > 10 {
                    requireForeground()
                    result["requested"] = AXUIElementPerformAction(element, kAXPressAction as CFString) == .success
                    var after = [Double]()
                    for _ in 0..<80 {
                        usleep(5000)
                        guard let next = rect(element) else { break }
                        after.append(next.minX - frame.minX)
                    }
                    result["after"] = after
                    break
                }
            }
            result["xs"] = xs
        }
        return true
    }) else { fail("Missing actionable control: \(args.last!)") }
case "scroll", "scroll-run", "click":
    guard args.count >= 6, let x = Double(args[4]), let y = Double(args[5]) else { fail("Expected point") }
    let point = CGPoint(x: frame.minX + x, y: frame.minY + y)
    guard frame.contains(point) else { fail("Point outside window") }
    if args[3] != "click" {
        guard args.count == 7, let delta = Int32(args[6]) else { fail("Expected delta") }
        post(CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left))
        usleep(20000)
        let steps = args[3] == "scroll-run" ? 120 : 1
        for _ in 0..<steps {
            let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: delta, wheel2: 0, wheel3: 0)
            event?.location = point
            post(event)
            if steps > 1 { usleep(16667) }
        }
    } else {
        for type in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
            post(CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point, mouseButton: .left))
            usleep(20000)
        }
    }
case "draft", "erase-pair":
    let keys: [CGKeyCode] = args[3] == "draft" ? [18, 19, 20, 51] : [51, 51]
    for key in keys {
        for down in [true, false] { post(CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: down)) }
        usleep(50000)
    }
default: fail("Unknown action")
}
print(String(decoding: try JSONSerialization.data(withJSONObject: result), as: UTF8.self))
