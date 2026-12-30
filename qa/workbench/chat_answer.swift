import Cocoa

@main struct ChatAnswerInput {
    static func main() {
        func fail(_ message: String) -> Never { print(message); exit(2) }
        let args = CommandLine.arguments
        let qa = FileManager.default.currentDirectoryPath + "/target/qa/"
        guard args.count == 6, let pid = pid_t(args[1]), pid > 0,
              args[2].hasPrefix(qa), args[2].hasSuffix("/source/target/release/aleph-nsh-shell"),
              URL(fileURLWithPath: args[2]).resolvingSymlinksInPath().path == args[2] else { fail("identity") }
        let label = args[3], before = args[4], text = args[5]
        guard (["消息", "Message"].contains(label) && before.isEmpty && text.count == 12 &&
               text.range(of: "^qa[0-9a-f]{10}$", options: .regularExpression) != nil)
            || (label == "Quantity" && before == "2" && text == "3")
            || (label == "Quantity" && before == "3" && (text.isEmpty || text == "0"))
            || (label == "Quantity" && before == "0" && (text.isEmpty || text == "3")) else { fail("fixture") }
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
