// Read the accessibility tree of one owned NSH window in window-local points.
import AppKit
import ApplicationServices
import ScreenCaptureKit

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else { return nil }
    return value
}

func frame(_ element: AXUIElement) -> CGRect? {
    var point = CGPoint.zero
    var size = CGSize.zero
    guard let p = attribute(element, kAXPositionAttribute), CFGetTypeID(p) == AXValueGetTypeID(),
          let s = attribute(element, kAXSizeAttribute), CFGetTypeID(s) == AXValueGetTypeID(),
          AXValueGetValue(p as! AXValue, .cgPoint, &point), AXValueGetValue(s as! AXValue, .cgSize, &size),
          size.width > 0, size.height > 0 else { return nil }
    return CGRect(origin: point, size: size)
}

func bounds(_ rect: CGRect) -> [CGFloat] { [rect.minX, rect.minY, rect.width, rect.height] }

func tree(_ root: AXUIElement, origin: CGPoint) -> [[String: Any]] {
    var rows: [[String: Any]] = []
    func visit(_ element: AXUIElement, level: Int) {
        guard level < 24 else { return }
        let labels = [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute, kAXIdentifierAttribute]
            .compactMap { attribute(element, $0) as? String }.filter { !$0.isEmpty }
        var row: [String: Any] = ["role": attribute(element, kAXRoleAttribute) as? String ?? "",
                                  "labels": labels, "level": level]
        if let rect = frame(element) {
            row["bounds"] = bounds(rect.offsetBy(dx: -origin.x, dy: -origin.y))
        }
        rows.append(row)
        for child in attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [] {
            visit(child, level: level + 1)
        }
    }
    visit(root, level: 0)
    return rows
}

let args = CommandLine.arguments
guard args.count == 3, let pid = pid_t(args[1]), pid > 0, let id = CGWindowID(args[2]), id > 0 else {
    fail("Expected shell PID and window ID")
}
guard #available(macOS 14.0, *) else { fail("Window scale requires macOS 14 or later") }
// ScreenCaptureKit needs an initialized WindowServer connection.
_ = NSApplication.shared
let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
guard let window = content.windows.first(where: { $0.windowID == id && $0.windowLayer == 0 &&
    $0.owningApplication?.processID == pid && $0.title == "Aleph" }),
    let executable = NSRunningApplication(processIdentifier: pid)?.executableURL?.path,
    let windows = attribute(AXUIElementCreateApplication(pid), kAXWindowsAttribute) as? [AXUIElement],
    let root = windows.first(where: { frame($0) == window.frame &&
        attribute($0, kAXTitleAttribute) as? String == "Aleph" }) else {
    fail("Cannot match visible Aleph window to pid, executable and AX frame")
}
let snapshot: [String: Any] = ["pid": pid, "window_id": id, "executable": executable,
                               "bounds": bounds(window.frame),
                               "scale": SCContentFilter(desktopIndependentWindow: window).pointPixelScale,
                               "rows": tree(root, origin: window.frame.origin)]
FileHandle.standardOutput.write(try JSONSerialization.data(withJSONObject: snapshot))
