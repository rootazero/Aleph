import Cocoa
import Carbon

// Only the composition driver uses this helper. Never change the input source.
@main struct WorkspaceIME {
    static func main() {
        func fail(_ reason: String) -> Never { print(reason); exit(2) }
        func sourceID() -> String {
            let source = TISCopyCurrentKeyboardInputSource().takeRetainedValue()
            guard let value = TISGetInputSourceProperty(source, kTISPropertyInputSourceID) else { fail("无法读取输入源") }
            return Unmanaged<CFString>.fromOpaque(value).takeUnretainedValue() as String
        }
        let args = CommandLine.arguments
        if args.count == 1 { print(sourceID()); return }
        guard args.count == 4, let pid = pid_t(args[1]), pid > 0, let code = CGKeyCode(args[3]),
              [45, 34, 4, 8, 0, 31, 49, 53].contains(code) else { fail("输入参数无效") }
        let app = AXUIElementCreateApplication(pid)
        for press in [true, false] {
            guard sourceID() == args[2] else { fail("中文输入源已变化") }
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  let focused = attribute(app, "AXFocusedUIElement") else { fail("没有 AX 焦点") }
            let element = focused as! AXUIElement
            var owner: pid_t = 0
            guard AXUIElementGetPid(element, &owner) == .success, owner == pid,
                  ["AXTextArea", "AXTextField"].contains(attribute(element, "AXRole") as? String ?? ""),
                  ["AXDescription", "AXTitle"].contains(where: { ["Message", "消息"].contains(attribute(element, $0) as? String ?? "") })
            else { fail("AX 焦点不在测试消息输入框") }
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: press),
                  NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else { fail("测试窗口失焦") }
            event.flags = []
            event.postToPid(pid)
        }
    }
}
