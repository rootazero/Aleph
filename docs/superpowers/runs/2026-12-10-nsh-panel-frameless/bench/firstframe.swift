import AppKit
import ApplicationServices
// firstframe <binary> <label>: launches the binary (environment inherited), polls its AX tree every 10 ms,
// prints ms from spawn until an element with the label exists, then terminates it.
let label = CommandLine.arguments[2]
func value(_ e: AXUIElement, _ k: String) -> CFTypeRef? { var v: CFTypeRef?; AXUIElementCopyAttributeValue(e, k as CFString, &v); return v }
func find(_ e: AXUIElement, _ depth: Int) -> Bool {
  for k in ["AXDescription", "AXTitle", "AXValue"] { if (value(e, k) as? String) == label { return true } }
  if depth > 40 { return false }
  for c in (value(e, "AXChildren") as? [AXUIElement]) ?? [] { if find(c, depth + 1) { return true } }
  return false
}
let task = Process()
task.executableURL = URL(fileURLWithPath: CommandLine.arguments[1])
task.standardOutput = FileHandle.nullDevice
task.standardError = FileHandle.nullDevice
let start = DispatchTime.now().uptimeNanoseconds
try! task.run()
let app = AXUIElementCreateApplication(task.processIdentifier)
var ms = -1.0
while Double(DispatchTime.now().uptimeNanoseconds - start) / 1e6 < 20000 {
  if ((value(app, "AXWindows") as? [AXUIElement]) ?? []).contains(where: { find($0, 0) }) {
    ms = Double(DispatchTime.now().uptimeNanoseconds - start) / 1e6; break
  }
  usleep(10000)
}
task.terminate(); task.waitUntilExit()
print(String(format: "%.0f", ms))
