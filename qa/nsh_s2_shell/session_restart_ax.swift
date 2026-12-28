import AppKit
import ApplicationServices
import Foundation

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else {
        return nil
    }
    return value
}

func accessibilityTree(_ windows: [AXUIElement], target: String?,
                       action: ((AXUIElement, String) -> Bool)?) -> [[String: Any]] {
    var rows: [[String: Any]] = []
    var acted = false

    func visit(_ element: AXUIElement, depth: Int) {
        guard !acted, depth < 24 else { return }
        let role = attribute(element, kAXRoleAttribute) as? String ?? ""
        let labels = [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute,
                      kAXIdentifierAttribute, kAXPlaceholderValueAttribute]
            .compactMap { attribute(element, $0) as? String }
            .filter { !$0.isEmpty }
        var row: [String: Any] = ["role": role, "labels": labels, "level": depth]
        if let focused = attribute(element, kAXFocusedAttribute) as? Bool, focused {
            row["focused"] = true
        }
        if let selected = attribute(element, kAXSelectedAttribute) as? Bool, selected {
            row["selected"] = true
        }
        rows.append(row)
        if let target, labels.contains(target), action?(element, role) == true {
            acted = true
            return
        }
        for child in attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
            visit(child, depth: depth + 1)
        }
    }

    for window in windows { visit(window, depth: 0) }
    if let target, !acted { fail("No actionable accessibility element labeled \(target)") }
    return rows
}

func frame(_ element: AXUIElement) -> CGRect? {
    guard let position = attribute(element, kAXPositionAttribute),
          let size = attribute(element, kAXSizeAttribute),
          CFGetTypeID(position) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID() else {
        return nil
    }
    var origin = CGPoint.zero
    var dimensions = CGSize.zero
    guard AXValueGetValue(position as! AXValue, .cgPoint, &origin),
          AXValueGetValue(size as! AXValue, .cgSize, &dimensions),
          dimensions.width > 0, dimensions.height > 0 else { return nil }
    return CGRect(origin: origin, size: dimensions)
}

func visibleTextFieldCenter(_ element: AXUIElement, windows: [AXUIElement]) -> CGPoint? {
    guard let field = frame(element) else { return nil }
    for window in windows {
        guard let windowFrame = frame(window) else { continue }
        // A multiline field's accessibility frame can extend beyond the window.
        let visible = field.intersection(windowFrame)
        if !visible.isEmpty {
            return CGPoint(x: visible.midX, y: visible.midY)
        }
    }
    return nil
}

func waitForForeground(_ pid: pid_t) {
    let deadline = ProcessInfo.processInfo.systemUptime + 3
    while NSWorkspace.shared.frontmostApplication?.processIdentifier != pid {
        guard ProcessInfo.processInfo.systemUptime < deadline else { fail("NSH window did not come to the foreground") }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.05))
    }
}

func keyStroke(_ key: CGKeyCode, flags: CGEventFlags = []) {
    let source = CGEventSource(stateID: .hidSystemState)
    for down in [true, false] {
        guard let event = CGEvent(keyboardEventSource: source, virtualKey: key, keyDown: down) else {
            fail("Could not create keyboard event")
        }
        event.flags = flags
        event.post(tap: .cghidEventTap)
        if down { usleep(40_000) }
    }
}

func focusText(at point: CGPoint, in pid: pid_t) {
    waitForForeground(pid)
    let source = CGEventSource(stateID: .hidSystemState)
    for type in [CGEventType.leftMouseDown, .leftMouseUp] {
        CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left)?
            .post(tap: .cghidEventTap)
        usleep(80_000)
    }
}

func drag(from: CGPoint, to: CGPoint) {
    let source = CGEventSource(stateID: .hidSystemState)
    func post(_ type: CGEventType, _ point: CGPoint) {
        guard let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left) else {
            fail("Could not create a pointer event")
        }
        event.post(tap: .cghidEventTap)
        usleep(35_000)
    }
    post(.leftMouseDown, from)
    for step in 1...15 {
        let progress = CGFloat(step) / 15
        post(.leftMouseDragged, CGPoint(x: from.x + (to.x - from.x) * progress, y: from.y + (to.y - from.y) * progress))
    }
    post(.leftMouseUp, to)
}

func replaceText(at point: CGPoint, with text: String, in pid: pid_t) {
    focusText(at: point, in: pid)
    let pasteboard = NSPasteboard.general
    let saved = (pasteboard.pasteboardItems ?? []).map { item in
        item.types.compactMap { type in item.data(forType: type).map { (type, $0) } }
    }
    let originalChange = pasteboard.changeCount
    // Real keyboard events update the NSH input binding. Setting AXValue alone leaves it stale.
    keyStroke(0, flags: .maskCommand) // A
    usleep(80_000)
    guard pasteboard.changeCount == originalChange else { fail("Clipboard changed before the fixture could paste") }
    pasteboard.clearContents()
    let pasteboardReady = pasteboard.setString(text, forType: .string)
    let fixtureChange = pasteboard.changeCount
    if pasteboardReady {
        let pasteTime = DispatchTime.now().uptimeNanoseconds
        keyStroke(9, flags: .maskCommand) // V
        if ProcessInfo.processInfo.environment["ALEPH_QA_INPUT_TIMING"] == "1" {
            print("paste_ms=\(Double(pasteTime) / 1_000_000)")
        }
        usleep(500_000)
    }
    if pasteboard.changeCount == fixtureChange {
        pasteboard.clearContents()
        let items = saved.map { data in
            let item = NSPasteboardItem()
            for (type, bytes) in data { item.setData(bytes, forType: type) }
            return item
        }
        if !items.isEmpty { pasteboard.writeObjects(items) }
    }
    guard pasteboardReady else { fail("Could not stage the replacement title for paste") }
}

let args = Array(CommandLine.arguments.dropFirst())
switch args.first {
case "check":
    guard AXIsProcessTrusted() else { fail("Grant Accessibility access to the terminal running Aleph QA") }
case "launch":
    let configuration = NSWorkspace.OpenConfiguration()
    configuration.createsNewApplicationInstance = true
    configuration.environment = try JSONDecoder().decode([String: String].self, from: Data(args[2].utf8))
    NSWorkspace.shared.openApplication(at: URL(fileURLWithPath: args[1]), configuration: configuration) {
        app, error in
        guard let app else { fail("Could not launch NSH: \(String(describing: error))") }
        print(app.processIdentifier)
        exit(0)
    }
    RunLoop.main.run()
case "hover", "confirm-text", "type-motion", "list", "press", "choose", "focus-text", "replace-text", "submit-text", "arrow-from-text", "size", "bounds", "drag":
    let operation = args[0]
    let count = operation == "list" ? 2 : ["hover", "confirm-text", "type-motion", "press", "choose", "focus-text", "bounds"].contains(operation) ? 3 : operation == "drag" ? 5 : 4
    guard args.count == count, let pid = Int32(args[1]) else { fail("Invalid accessibility command arguments") }
    guard let running = NSRunningApplication(processIdentifier: pid), !running.isTerminated else {
        fail("NSH process \(pid) exited before the \(operation) action")
    }
    let app = AXUIElementCreateApplication(pid)
    if ["hover", "confirm-text", "type-motion", "replace-text", "submit-text", "arrow-from-text", "drag"].contains(operation) {
        guard CGPreflightPostEventAccess() else { fail("Grant Accessibility permission to send native input") }
        if NSWorkspace.shared.frontmostApplication?.processIdentifier != pid {
            running.unhide()
            if #available(macOS 14, *) {
                running.activate(options: [.activateAllWindows])
            } else {
                running.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
            }
            // A directly launched executable can remain behind another app after activate().
            AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
            if let window = (attribute(app, kAXWindowsAttribute) as? [AXUIElement])?.first {
                AXUIElementPerformAction(window, kAXRaiseAction as CFString)
            }
            waitForForeground(pid)
            RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.5))
        }
    }
    let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
    if operation == "size" {
        guard let window = windows.first, let width = Double(args[2]), let height = Double(args[3]) else {
            fail("Expected a native window and numeric dimensions")
        }
        var requested = CGSize(width: width, height: height)
        guard let value = AXValueCreate(.cgSize, &requested),
              AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, value) == .success,
              let actual = attribute(window, kAXSizeAttribute), CFGetTypeID(actual) == AXValueGetTypeID() else {
            fail("Could not resize the native window")
        }
        var size = CGSize.zero
        guard AXValueGetValue(actual as! AXValue, .cgSize, &size) else { fail("No native window size") }
        print("\(size.width) \(size.height)")
    } else if operation == "drag" {
        guard let dx = Double(args[3]), let dy = Double(args[4]) else { fail("Expected a numeric drag offset") }
        var start: CGPoint?
        _ = accessibilityTree(windows, target: args[2]) { element, _ in
            if let rect = frame(element) { start = CGPoint(x: rect.midX, y: rect.midY) }
            return start != nil
        }
        guard let start else { fail("No accessible bounds for \(args[2])") }
        drag(from: start, to: CGPoint(x: start.x + dx, y: start.y + dy))
    } else if operation == "choose" {
        let popups = windows.flatMap { attribute($0, kAXChildrenAttribute) as? [AXUIElement] ?? [] }
            .filter { (attribute($0, kAXRoleAttribute) as? String) == kAXListRole }
        _ = accessibilityTree(popups, target: args[2]) { element, _ in
            AXUIElementPerformAction(element, kAXPressAction as CFString) == .success
        }
    } else if operation == "list" {
        let rows = accessibilityTree(windows, target: nil, action: nil)
        print(String(decoding: try JSONSerialization.data(withJSONObject: rows), as: UTF8.self))
    } else {
        _ = accessibilityTree(windows, target: args[2]) { element, role in
            if operation == "bounds" {
                guard let rect = frame(element), !rect.isEmpty else { return false }
                print("\(rect.minX) \(rect.minY) \(rect.width) \(rect.height)")
                return true
            }
            if operation == "hover" {
                guard let bounds = frame(element), !bounds.isEmpty else { return false }
                // Cross the row boundary even when the previous window used the same coordinates.
                let source = CGEventSource(stateID: .hidSystemState)
                for y in [bounds.minY - 4, bounds.midY] {
                    waitForForeground(pid)
                    guard let event = CGEvent(mouseEventSource: source, mouseType: .mouseMoved,
                                              mouseCursorPosition: CGPoint(x: bounds.midX, y: y),
                                              mouseButton: .left) else { return false }
                    event.post(tap: .cghidEventTap)
                    RunLoop.current.run(until: Date(timeIntervalSinceNow: 1.0 / 30))
                }
                return true
            }
            if operation == "press" {
                return AXUIElementPerformAction(element, kAXPressAction as CFString) == .success
            }
            guard role == kAXTextFieldRole || role == kAXTextAreaRole,
                  let point = visibleTextFieldCenter(element, windows: windows) else { return false }
            if operation == "type-motion" {
                focusText(at: point, in: pid)
                let key: CGKeyCode = ProcessInfo.processInfo.environment["ALEPH_QA_IME"] == "1" ? 46 : 18 // M or 1
                for _ in 0..<20 {
                    guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else { fail("Lost foreground") }
                    print("key_ms=\(Double(DispatchTime.now().uptimeNanoseconds) / 1_000_000)")
                    keyStroke(key)
                    usleep(110_000)
                }
                return true
            }
            if operation == "confirm-text" {
                focusText(at: point, in: pid)
                keyStroke(36)
                return true
            }
            if operation == "focus-text" {
                focusText(at: point, in: pid)
                return true
            }
            replaceText(at: point, with: args[3], in: pid)
            if operation == "submit-text" { keyStroke(36) } // Return
            if operation == "arrow-from-text" { keyStroke(125) } // Down arrow
            return true
        }
    }
default:
    fail("Expected check, launch, hover, confirm-text, type-motion, list, press, choose, focus-text, replace-text, submit-text, arrow-from-text, size, bounds, or drag")
}
