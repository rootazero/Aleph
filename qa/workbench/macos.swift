import Cocoa
import Vision
import ScreenCaptureKit

#if !ADAPTIVE
let args = CommandLine.arguments
let pid = Int32(args[1])!
let title = args[2]
let count = Int(args[3])!
let app = AXUIElementCreateApplication(pid)
#endif
func attribute(_ node: AXUIElement, _ key: String) -> AnyObject? {
    var value: CFTypeRef?
    AXUIElementCopyAttributeValue(node, key as CFString, &value)
    return value
}
func tree(_ node: AXUIElement, _ depth: Int = 0) -> [String: Any] {
    var row = [String: Any]()
    for key in ["AXRole", "AXTitle", "AXDescription", "AXValue", "AXFocused"] {
        if let value = attribute(node, key) { row[key] = String(describing: value) }
    }
    if depth < 18, let children = attribute(node, "AXChildren") as? [AXUIElement] {
        row["children"] = children.prefix(60).map { tree($0, depth + 1) }
    }
    return row
}
func write(_ row: [String: Any]) {
    FileHandle.standardOutput.write(try! JSONSerialization.data(withJSONObject: row) + Data([10]))
}
func now() -> Int64 { CMClockGetTime(CMClockGetHostTimeClock()).convertScale(1_000_000_000, method: .default).value }
func pauseMs(_ ms: UInt64) async { try? await Task.sleep(nanoseconds: ms * 1_000_000) }

#if !ADAPTIVE
final class Recorder: NSObject, SCStreamOutput {
    var frames = [[Int64]]()
    var y = -1
    var dropped = 0
    var saved = false
    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard let meta = (CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]])?.first,
              let status = meta[.status] as? Int else { dropped += 1; return }
        if status == SCFrameStatus.idle.rawValue { return }
        guard status == SCFrameStatus.complete.rawValue, let image = sample.imageBuffer else { dropped += 1; return }
        let stamp = sample.presentationTimeStamp.convertScale(1_000_000_000, method: .default).value
        CVPixelBufferLockBaseAddress(image, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(image, .readOnly) }
        let base = CVPixelBufferGetBaseAddress(image)!.assumingMemoryBound(to: UInt8.self)
        let stride = CVPixelBufferGetBytesPerRow(image)
        var rows = [Int]()
        for i in 0..<CVPixelBufferGetHeight(image) {
            if [120, 320, 520].allSatisfy({ x in
                let p = base + i * stride + x * 4
                return p[0] > 195 && p[1] < 70 && p[2] > 195
            }) { rows.append(i) }
        }
        y = (4...8).contains(rows.count) ? (rows.first! + rows.last! + 1) / 2 : -1
        frames.append([stamp, Int64(y)])
        if !saved && (y >= 0 || frames.count == 1) {
            let bitmap = NSBitmapImageRep(ciImage: CIImage(cvPixelBuffer: image))
            try? bitmap.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: args[4]))
            saved = y >= 0
        }
    }
}

@main struct Probe {
    static func main() async throws {
        guard CGPreflightScreenCaptureAccess(), CGPreflightPostEventAccess(), AXIsProcessTrusted() else { write(["error":"permissions"]); exit(2) }
        guard let fixture = NSRunningApplication(processIdentifier: pid), attribute(app, "AXTitle") as? String == title else { exit(2) }
        if count == -1 {
            AXUIElementSetAttributeValue(app, "AXHidden" as CFString, kCFBooleanTrue)
            await pauseMs(350)
            exit(fixture.isHidden ? 0 : 2)
        }
        if fixture.isHidden { fixture.unhide() }
        fixture.activate(options: [.activateAllWindows])
        AXUIElementSetAttributeValue(app, "AXFrontmost" as CFString, kCFBooleanTrue)
        await pauseMs(650)
        if count == -2 { exit(fixture.isActive ? 0 : 2) }
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        guard let window = content.windows.first(where: { $0.owningApplication?.processID == pid && $0.windowLayer == 0 && $0.frame.width >= 640 }),
              let display = content.displays.first(where: { $0.frame.contains(window.frame) }), window.frame.width >= 640 else { write(["error":"fixture window unavailable"]); exit(2) }
        let frame = window.frame
        let config = SCStreamConfiguration()
        config.width = 640; config.height = 400
        config.sourceRect = CGRect(x: frame.minX - display.frame.minX, y: frame.minY - display.frame.minY, width: 640, height: 400)
        config.showsCursor = false
        config.pixelFormat = kCVPixelFormatType_32BGRA
        config.minimumFrameInterval = CMTime(value: 1, timescale: 120)
        let filter = SCContentFilter(display: display, including: content.windows.filter { $0.owningApplication?.processID == pid && $0.frame == frame })
        let stream = SCStream(filter: filter, configuration: config, delegate: nil)
        let rec = Recorder()
        try stream.addStreamOutput(rec, type: .screen, sampleHandlerQueue: .main)
        @discardableResult func mouse(_ type: CGEventType, _ x: Int, _ y: Int) -> Int64 {
            let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: CGPoint(x: frame.minX + CGFloat(x), y: frame.minY + CGFloat(y)), mouseButton: .left)!
            let windows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, 0) as? [[String: Any]]
            let hit = windows?.first { row in
                guard row[kCGWindowLayer as String] as? Int == 0, let bounds = row[kCGWindowBounds as String] as? [String: Any],
                      let rect = CGRect(dictionaryRepresentation: bounds as CFDictionary) else { return false }
                return rect.contains(event.location)
            }
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                  hit?[kCGWindowOwnerPID as String] as? Int32 == pid else { write(["error":"fixture lost focus", "front":NSWorkspace.shared.frontmostApplication?.processIdentifier == pid, "hit":hit?[kCGWindowOwnerPID as String] as? Int32 == pid]); exit(5) }
            var node: AXUIElement?
            var child: AXUIElement?
            var owner: pid_t = 0
            guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(event.location.x), Float(event.location.y), &node) == .success,
                  let node, AXUIElementGetPid(node, &owner) == .success,
                  owner == pid || (AXUIElementCopyElementAtPosition(app, Float(event.location.x), Float(event.location.y), &child) == .success && child == node) else { write(["error":"fixture occluded"]); exit(5) }
            let stamp = now()
            event.post(tap: .cghidEventTap)
            return stamp
        }
        func key(_ code: CGKeyCode) async {
            guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else { exit(5) }
            for down in [true, false] {
                CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)?.postToPid(pid)
            }
            await pauseMs(55)
        }
        if count == -3 {
            write(["ready":true])
            while let command = readLine() {
                func click(_ x: Int, _ y: Int) async {
                    mouse(.leftMouseDown, x, y)
                    await pauseMs(25)
                    mouse(.leftMouseUp, x, y)
                    await pauseMs(150)
                }
                switch command {
                case "inspect":
                    try await stream.startCapture()
                    for _ in 0..<100 where !rec.saved { await pauseMs(20) }
                    try await stream.stopCapture()
                    if args.last == "pixels", let image = NSImage(contentsOfFile: args[4])?.cgImage(forProposedRect: nil, context: nil, hints: nil),
                       let cell = image.cropping(to: CGRect(x: 3, y: 75, width: 152, height: 34)) {
                        guard let bitmap = CGContext(data: nil, width: cell.width * 4, height: cell.height * 4,
                            bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceGray(),
                            bitmapInfo: CGImageAlphaInfo.none.rawValue) else { exit(6) }
                        bitmap.interpolationQuality = .high
                        bitmap.draw(cell, in: CGRect(x: 0, y: 0, width: bitmap.width, height: bitmap.height))
                        let request = VNRecognizeTextRequest()
                        request.recognitionLevel = .fast
                        request.usesLanguageCorrection = false
                        try VNImageRequestHandler(cgImage: bitmap.makeImage()!).perform([request])
                        let values = (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
                        write(["command":command, "tree":tree(app), "ns":now(), "cell":values])
                        continue
                    }
                case "toggle": await click(90, 372)
                case "other": await click(270, 372)
                case "visibility": await click(450, 372)
                case "type":
                    await click(65, 92)
                    for code: CGKeyCode in [6, 4, 31, 45, 5, 5, 32, 31] { await key(code) }
                case "cancel": await key(53)
                case "blur": await click(220, 92)
                case "confirm": await key(49)
                case "edit":
                    await click(65, 92)
                    await key(18)
                default: exit(6)
                }
                await pauseMs(250)
                write(["command":command, "tree":tree(app), "ns":now()])
            }
            return
        }
        try await stream.startCapture()
        for _ in 0..<150 where !rec.saved { await pauseMs(20) }
        write(["initial":rec.y, "clock":"CMClock.host ns", "bounds":NSStringFromRect(frame), "frames": rec.frames.suffix(4).map { $0 }])
        guard rec.saved else { write(["error":"no marker", "tree":tree(app)]); exit(3) }
        write(["before":tree(app)])
        await pauseMs(750)
        let top = rec.y - 60
        mouse(.leftMouseDown, 65, top - 20); mouse(.leftMouseUp, 65, top - 20)
        await pauseMs(120)
        write(["tree":tree(app)])
        for action in ["cancel", "blur", "confirm"] {
            mouse(.leftMouseDown, 65, top - 20); mouse(.leftMouseUp, 65, top - 20)
            for code: CGKeyCode in [6, 4, 31, 45, 5, 5, 32, 31] { await key(code) }
            write(["ime": action, "stage":"typed", "ns":now(), "tree":tree(app)])
            if action == "blur" {
                mouse(.leftMouseDown, 215, top - 20); mouse(.leftMouseUp, 215, top - 20)
            } else { await key(action == "cancel" ? 53 : 49) }
            await pauseMs(120)
            write(["ime": action, "stage":"after", "ns":now(), "tree":tree(app)])
            await key(53)
        }
        await key(48)
        await key(18)
        await pauseMs(200)
        write(["keyboard":"tab-1", "tree":tree(app)])
        for phase in ["cold", "warm"] {
            for index in 0..<count {
                let source = rec.y
                let target = source < top + 105 ? top + 150 : top + 60
                guard source >= top && source <= top + 240 else { write(["error":"lost marker"]); exit(4) }
                rec.frames = []; rec.dropped = 0
                mouse(.mouseMoved, 320, source)
                let start = mouse(.leftMouseDown, 320, source)
                await pauseMs(5)
                mouse(.leftMouseDragged, 320, target)
                await pauseMs(18)
                mouse(.leftMouseDragged, 320, target)
                await pauseMs(5)
                mouse(.leftMouseUp, 320, target)
                for _ in 0..<50 where abs(rec.y - target) > 1 { await pauseMs(5) }
                await pauseMs(50)
                write(["phase":phase, "index":index, "start":start, "source":source, "target":target, "frames":rec.frames, "dropped":rec.dropped])
            }
        }
        try await stream.stopCapture()
    }
}

#endif
