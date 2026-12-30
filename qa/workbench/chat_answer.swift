import Cocoa

struct ChartObservation {
    var front, focused: CGWindowID
    var scale: CGFloat
    var viewport, chart, dock: CGRect
    var button: CGRect?
    var unobscured, enabled, hit: Bool
}

struct ChartRequest: Decodable {
    let window: CGWindowID
    let origin: [CGFloat]
    let scale: CGFloat
    let size, chart, dock: [CGFloat]
    let button: [CGFloat]?

    func perform(_ current: ChartObservation, bottom: Bool, press: () -> Bool) -> Bool {
        let viewport = current.viewport, rect = current.chart
        func matches(_ frame: CGRect, _ row: [CGFloat]) -> Bool {
            let values = [frame.minX - viewport.minX, frame.minY - viewport.minY, frame.width, frame.height]
            return viewport.contains(frame) && values.map { $0.rounded() } == row && values.allSatisfy {
                let pixel = $0 * scale
                return pixel.isFinite && pixel.rounded() == pixel
            }
        }
        guard window != 0, current.front == window, current.focused == window, current.unobscured,
              scale > 0, scale == current.scale, origin == [viewport.minX, viewport.minY],
              size == [viewport.width, viewport.height],
              matches(rect, chart), rect.width >= 60, rect.height == 144, rect.width == chart[2],
              matches(current.dock, dock) else { return false }
        var covered = rect.maxY > current.dock.minY
        if let bounds = current.button {
            guard let button, matches(bounds, button) else { return false }
            covered = covered || rect.intersects(bounds)
        } else if button != nil { return false }
        if !bottom { return !covered }
        return covered && current.button != nil && current.enabled && current.hit && press()
    }
}

#if !CHART_TEST
// AXWindow alone does not distinguish overlapping windows of the same process.
private func windowNumber(_ window: AXUIElement) -> CGWindowID? {
    typealias GetWindow = @convention(c) (AXUIElement, UnsafeMutablePointer<CGWindowID>) -> AXError
    guard let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "_AXUIElementGetWindow") else { return nil }
    var number: CGWindowID = 0
    guard unsafeBitCast(symbol, to: GetWindow.self)(window, &number) == .success else { return nil }
    return number
}

@main struct ChatAnswerInput {
    static func main() {
        func fail(_ message: String) -> Never { print(message); exit(2) }
        let args = CommandLine.arguments
        let qa = FileManager.default.currentDirectoryPath + "/target/qa/"
        guard (6...7).contains(args.count), let pid = pid_t(args[1]), pid > 0,
              args[2].hasPrefix(qa), args[2].hasSuffix("/source/target/release/aleph-nsh-shell"),
              URL(fileURLWithPath: args[2]).resolvingSymlinksInPath().path == args[2] else { fail("identity") }
        let label = args[3], before = args[4], text = args[5]
        let chartRequest = label == "Quantity" && ((text == "bottom" && before == "3")
            || (text == "chart" && ["0", "3"].contains(before)))
        guard chartRequest || (["消息", "Message"].contains(label) && before.isEmpty && text.count == 12 &&
               text.range(of: "^qa[0-9a-f]{10}$", options: .regularExpression) != nil)
            || (label == "Quantity" && before == "2" && text == "3")
            || (label == "Quantity" && before == "3" && (text.isEmpty || text == "0"))
            || (label == "Quantity" && before == "0" && (text.isEmpty || text == "3")) else { fail("fixture") }
        guard args.count == (chartRequest ? 7 : 6) else { fail("missing chart request") }
        let app = AXUIElementCreateApplication(pid)
        func field(_ expected: String) -> AXUIElement {
            guard let process = NSWorkspace.shared.frontmostApplication, process.processIdentifier == pid,
                  process.executableURL?.path == args[2], let focus = attribute(app, "AXFocusedUIElement"),
                  let window = attribute(app, "AXFocusedWindow") else { fail("lost focus") }
            let element = focus as! AXUIElement
            var owner: pid_t = 0
            guard AXUIElementGetPid(element, &owner) == .success, owner == pid,
                  let local = attribute(element, "AXWindow"), CFEqual(window, local),
                  ["AXTextArea", "AXTextField"].contains(attribute(element, "AXRole") as? String ?? ""),
                  ["AXDescription", "AXTitle"].contains(where: { attribute(element, $0) as? String == label }),
                  attribute(element, "AXValue") as? String == expected else { fail("changed target or value") }
            return element
        }
        let element = field(before)
        if chartRequest {
            guard let root = attribute(app, "AXFocusedWindow") else { fail("missing window") }
            let window = root as! AXUIElement
            func owned(_ node: AXUIElement) -> Bool {
                var owner: pid_t = 0
                return AXUIElementGetPid(node, &owner) == .success && owner == pid
            }
            func sameWindow(_ node: AXUIElement) -> Bool {
                guard let local = attribute(node, "AXWindow") else { return false }
                return owned(node) && CFEqual(local, window)
            }
            func checkFocus() {
                guard let current = attribute(app, "AXFocusedWindow"), CFEqual(current, window),
                      owned(window), sameWindow(element), CFEqual(element, field(before)) else { fail("focus changed") }
            }
            func frame(_ node: AXUIElement) -> CGRect {
                var point = CGPoint.zero, size = CGSize.zero
                guard let p = attribute(node, "AXPosition"), let s = attribute(node, "AXSize"),
                      CFGetTypeID(p) == AXValueGetTypeID(), CFGetTypeID(s) == AXValueGetTypeID(),
                      AXValueGetValue(p as! AXValue, .cgPoint, &point), AXValueGetValue(s as! AXValue, .cgSize, &size),
                      point.x.isFinite, point.y.isFinite, size.width.isFinite, size.height.isFinite,
                      size.width > 0, size.height > 0 else { fail("invalid frame") }
                return CGRect(origin: point, size: size)
            }
            checkFocus()
            let viewport = frame(window)
            var charts = [AXUIElement](), buttons = [AXUIElement](), attachments = [AXUIElement]()
            func visit(_ node: AXUIElement, _ depth: Int) {
                guard depth <= 70 else { fail("excessive depth") }
                let identifier = attribute(node, "AXIdentifier") as? String
                if identifier == "chat-bottom" { buttons.append(node) }
                if identifier == "chat-glass-attach" { attachments.append(node) }
                if attribute(node, "AXRole") as? String == "AXGroup",
                   ["AXTitle", "AXDescription"].contains(where: {
                       ["Value chart", "数值图"].contains(attribute(node, $0) as? String ?? "")
                   }) { charts.append(node) }
                for child in attribute(node, "AXChildren") as? [AXUIElement] ?? [] { visit(child, depth + 1) }
            }
            visit(window, 0)
            guard charts.count == 1, let chart = charts.first, sameWindow(chart),
                  attachments.count == 1, let dock = attachments.first, sameWindow(dock),
                  attribute(dock, "AXRole") as? String == "AXButton", buttons.count <= 1 else { fail("ambiguous layout") }
            let rect = frame(chart), input = frame(dock)
            guard let request = try? JSONDecoder().decode(ChartRequest.self, from: Data(args[6].utf8)),
                  viewport.contains(frame(element)) else { fail("invalid chart request") }
            let bottom = text == "bottom", button = buttons.first
            let buttonFrame = button.map(frame)
            let target = bottom ? (buttonFrame ?? rect) : rect
            // Window-only screenshots can hide floating windows above the fixture.
            guard let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], 0)
                    as? [[String: Any]], let index = windows.firstIndex(where: { $0[kCGWindowLayer as String] as? Int == 0 }),
                  let front = windows[index][kCGWindowNumber as String] as? CGWindowID,
                  windows[index][kCGWindowOwnerPID as String] as? pid_t == pid,
                  let bounds = windows[index][kCGWindowBounds as String] as? NSDictionary,
                  CGRect(dictionaryRepresentation: bounds) == viewport else { fail("wrong front window") }
            let unobscured = windows.prefix(index).allSatisfy { overlay in
                guard let bounds = overlay[kCGWindowBounds as String] as? NSDictionary,
                      let area = CGRect(dictionaryRepresentation: bounds) else { return false }
                return !area.intersects(target)
            }
            guard let primary = NSScreen.screens.first else { fail("missing display") }
            let screenFrame = CGRect(x: viewport.minX, y: primary.frame.maxY - viewport.maxY,
                                     width: viewport.width, height: viewport.height)
            guard let screen = NSScreen.screens.first(where: { $0.frame.contains(screenFrame) }),
                  frame(window) == viewport, frame(chart) == rect, frame(dock) == input,
                  let focused = windowNumber(window) else { fail("layout or window changed") }
            var enabled = false, hit = false
            if let button {
                guard sameWindow(button), frame(button) == buttonFrame,
                      attribute(button, "AXIdentifier") as? String == "chat-bottom",
                      attribute(button, "AXRole") as? String == "AXButton" else { fail("wrong button") }
                if bottom {
                    enabled = attribute(button, "AXEnabled") as? Bool == true
                    var node: AXUIElement?
                    hit = AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(target.midX),
                        Float(target.midY), &node) == .success && node.map { CFEqual($0, button) } == true
                }
            }
            checkFocus()
            let observed = ChartObservation(front: front, focused: focused, scale: screen.backingScaleFactor,
                viewport: viewport, chart: rect, dock: input, button: buttonFrame,
                unobscured: unobscured, enabled: enabled, hit: hit)
            guard request.perform(observed, bottom: bottom, press: {
                guard let button else { return false }
                return AXUIElementPerformAction(button, kAXPressAction as CFString) == .success
            }) else { fail("chart observation or press refused") }
            if bottom {
                usleep(450000)
                checkFocus()
            } else {
                print(rect.minX - viewport.minX, rect.minY - viewport.minY, rect.width, rect.height)
            }
            return
        }
        if text.isEmpty { return }
        var writable: DarwinBoolean = false
        guard AXUIElementIsAttributeSettable(element, "AXValue" as CFString, &writable) == .success,
              writable.boolValue, CFEqual(element, field(before)),
              AXUIElementSetAttributeValue(element, "AXValue" as CFString, text as CFString) == .success
        else { fail("AX change refused") }
        usleep(500000)
        guard CFEqual(element, field(text)) else { fail("AX changed") }
    }
}
#endif
