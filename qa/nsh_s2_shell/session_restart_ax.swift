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
        rows.append(["role": role, "labels": labels, "level": depth])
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

func textFieldCenter(_ element: AXUIElement) -> CGPoint? {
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
    return CGPoint(x: origin.x + dimensions.width / 2, y: origin.y + dimensions.height / 2)
}

func waitForForeground(_ pid: pid_t) {
    let deadline = ProcessInfo.processInfo.systemUptime + 3
    while NSWorkspace.shared.frontmostApplication?.processIdentifier != pid {
        guard ProcessInfo.processInfo.systemUptime < deadline else { fail("NSH window did not come to the foreground") }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.05))
    }
}

func replaceText(at point: CGPoint, with text: String, in pid: pid_t) {
    waitForForeground(pid)
    let source = CGEventSource(stateID: .hidSystemState)
    for type in [CGEventType.leftMouseDown, .leftMouseUp] {
        CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left)?
            .post(tap: .cghidEventTap)
        usleep(80_000)
    }

    let pasteboard = NSPasteboard.general
    let saved = (pasteboard.pasteboardItems ?? []).map { item in
        item.types.compactMap { type in item.data(forType: type).map { (type, $0) } }
    }
    let originalChange = pasteboard.changeCount
    // Real keyboard events update the NSH input binding. Setting AXValue alone leaves it stale.
    func command(_ key: CGKeyCode) {
        for down in [true, false] {
            let event = CGEvent(keyboardEventSource: source, virtualKey: key, keyDown: down)
            event?.flags = .maskCommand
            event?.post(tap: .cghidEventTap)
        }
    }
    command(0) // A
    usleep(80_000)
    guard pasteboard.changeCount == originalChange else { fail("Clipboard changed before the fixture could paste") }
    pasteboard.clearContents()
    let pasteboardReady = pasteboard.setString(text, forType: .string)
    let fixtureChange = pasteboard.changeCount
    if pasteboardReady {
        command(9) // V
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
case "list", "press", "replace-text":
    let operation = args[0]
    let count = operation == "list" ? 2 : operation == "press" ? 3 : 4
    guard args.count == count, let pid = Int32(args[1]) else { fail("Invalid accessibility command arguments") }
    guard let running = NSRunningApplication(processIdentifier: pid), !running.isTerminated else {
        fail("NSH process \(pid) exited before the \(operation) action")
    }
    let app = AXUIElementCreateApplication(pid)
    if operation == "replace-text" {
        guard CGPreflightPostEventAccess() else { fail("Grant Accessibility permission to send native input") }
        running.unhide()
        if #available(macOS 14, *) {
            running.activate(options: [.activateAllWindows])
        } else {
            running.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
        }
        waitForForeground(pid)
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.5))
    }
    let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
    if operation == "list" {
        let rows = accessibilityTree(windows, target: nil, action: nil)
        print(String(decoding: try JSONSerialization.data(withJSONObject: rows), as: UTF8.self))
    } else {
        _ = accessibilityTree(windows, target: args[2]) { element, role in
            if operation == "press" {
                return AXUIElementPerformAction(element, kAXPressAction as CFString) == .success
            }
            guard role == kAXTextFieldRole, let point = textFieldCenter(element) else { return false }
            replaceText(at: point, with: args[3], in: pid)
            return true
        }
    }
default:
    fail("Expected check, launch, list, press, or replace-text")
}
