import AppKit
import AVFoundation
import Foundation
import ScreenCaptureKit

func fail(_ reason: String) -> Never {
    FileHandle.standardError.write(Data((reason + "\n").utf8))
    exit(1)
}

func milliseconds() -> Double {
    Double(DispatchTime.now().uptimeNanoseconds) / 1_000_000
}

func logFile(_ url: URL) throws -> FileHandle {
    try Data().write(to: url, options: .withoutOverwriting)
    return try FileHandle(forWritingTo: url)
}

func log(_ file: FileHandle, _ row: [String: Any]) {
    do {
        var data = try JSONSerialization.data(withJSONObject: row)
        data.append(10)
        try file.write(contentsOf: data)
    } catch { fail("Cannot save sample: \(error)") }
}

let nanosPerTick: Double = {
    var info = mach_timebase_info_data_t()
    guard mach_timebase_info(&info) == KERN_SUCCESS else { fail("Cannot read Mach timebase") }
    return Double(info.numer) / Double(info.denom)
}()

func sample(_ file: FileHandle, _ pid: pid_t, _ role: String) {
    var usage = rusage_info_v2()
    let status = withUnsafeMutablePointer(to: &usage) {
        $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
            proc_pid_rusage(pid, RUSAGE_INFO_V2, $0)
        }
    }
    guard status == 0 else { fail("Cannot sample \(role) PID \(pid): \(errno)") }
    let cpu = UInt64((Double(usage.ri_user_time + usage.ri_system_time) * nanosPerTick).rounded())
    log(file, ["ms": milliseconds(), "role": role, "pid": pid, "cpu_ns": cpu,
               "rss_bytes": usage.ri_resident_size, "ns_per_tick": nanosPerTick])
}

@available(macOS 13.0, *)
final class Recording: NSObject, SCStreamOutput, SCStreamDelegate {
    let queue = DispatchQueue(label: "motion.video")
    let writer: AVAssetWriter
    let input: AVAssetWriterInput
    let frames: FileHandle
    var start: CMTime?
    var count = 0

    init(directory: URL, config: SCStreamConfiguration) throws {
        frames = try logFile(directory.appendingPathComponent("frames.jsonl"))
        writer = try AVAssetWriter(outputURL: directory.appendingPathComponent("window.mov"), fileType: .mov)
        input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: config.width, AVVideoHeightKey: config.height,
            AVVideoCompressionPropertiesKey: [AVVideoAllowFrameReorderingKey: false,
                                              AVVideoAverageBitRateKey: 16_000_000]
        ])
        input.expectsMediaDataInRealTime = true
        writer.add(input)
        guard writer.startWriting() else { fail("Cannot start writer: \(String(describing: writer.error))") }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        fail("ScreenCaptureKit stopped: \(error)")
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer buffer: CMSampleBuffer, of type: SCStreamOutputType) {
        let pts = buffer.presentationTimeStamp
        let info = CMSampleBufferGetSampleAttachmentsArray(buffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]]
        let status = (info?.first?[.status] as? Int).flatMap(SCFrameStatus.init(rawValue:))
        var row: [String: Any] = ["ms": milliseconds(), "status": status?.rawValue ?? -1]
        if pts.isNumeric { row["pts_ms"] = pts.seconds * 1000 }
        if let display = info?.first?[.displayTime] as? UInt64 {
            row["display_ms"] = Double(display) * nanosPerTick / 1_000_000
        }
        if status == .complete, buffer.isValid, pts.isNumeric, buffer.imageBuffer != nil {
            if start == nil {
                writer.startSession(atSourceTime: pts)
                start = pts
            }
            if input.isReadyForMoreMediaData {
                guard input.append(buffer) else { fail("Video write failed: \(String(describing: writer.error))") }
                row["video_ms"] = (pts - start!).seconds * 1000
                row["frame"] = count
                count += 1
            } else {
                row["dropped"] = "encoder_busy"
            }
        } else if status != .idle {
            row["dropped"] = "incomplete"
        }
        log(frames, row)
    }

    func finish() async throws {
        queue.sync {
            guard count > 0 else { fail("ScreenCaptureKit delivered no complete frames") }
            input.markAsFinished()
        }
        await writer.finishWriting()
        guard writer.status == .completed else { fail("Cannot finish video: \(String(describing: writer.error))") }
        try frames.close()
    }
}

@available(macOS 13.0, *)
func capture(_ shell: pid_t, _ core: pid_t, _ windowID: CGWindowID, _ directory: URL, _ fps: Int) async throws {
    var recording: Recording?
    var stream: SCStream?
    if fps > 0 {
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        guard let window = content.windows.first(where: {
            $0.windowID == windowID && $0.owningApplication?.processID == shell && $0.windowLayer == 0
        }) else { fail("No visible window \(windowID) for shell PID \(shell)") }
        let filter = SCContentFilter(desktopIndependentWindow: window)
        let config = SCStreamConfiguration()
        config.width = 2 * Int(ceil(window.frame.width / 2))
        config.height = 2 * Int(ceil(window.frame.height / 2))
        config.minimumFrameInterval = CMTime(value: 1, timescale: Int32(fps))
        config.queueDepth = 6
        config.showsCursor = false
        config.pixelFormat = kCVPixelFormatType_32BGRA
        if #available(macOS 14.0, *) { config.ignoreShadowsSingleWindow = true }
        let output = try Recording(directory: directory, config: config)
        let source = SCStream(filter: filter, configuration: config, delegate: output)
        try source.addStreamOutput(output, type: .screen, sampleHandlerQueue: output.queue)
        try await source.startCapture()
        stream = source
        recording = output
    }
    let resources = try logFile(directory.appendingPathComponent("resources.jsonl"))
    let queue = DispatchQueue(label: "motion.resources")
    let timer = DispatchSource.makeTimerSource(queue: queue)
    func observe(_ corePID: pid_t) {
        timer.setEventHandler {
            sample(resources, shell, "shell")
            if corePID > 0 { sample(resources, corePID, "core") }
        }
    }
    observe(core)
    timer.schedule(deadline: .now(), repeating: .milliseconds(50))
    timer.resume()
    FileHandle.standardOutput.write(Data("READY\n".utf8))
    while let line = await Task.detached(operation: { readLine() }).value, let pid = pid_t(line), pid >= 0 {
        queue.sync { observe(pid) }
        FileHandle.standardOutput.write(Data("READY\n".utf8))
    }
    timer.cancel()
    queue.sync { }
    try resources.close()
    try await stream?.stopCapture()
    try await recording?.finish()
}

let args = CommandLine.arguments
guard args.count == 6, let shell = Int32(args[1]), shell > 0, let core = Int32(args[2]), core > 0,
      let windowID = UInt32(args[3]), let fps = Int(args[5]), (0...240).contains(fps) else {
    fail("usage: motion-capture SHELL_PID CORE_PID WINDOW_ID OUT FPS (0 disables recording)")
}
if #available(macOS 13.0, *) {
    // Initialize the window server connection before ScreenCaptureKit.
    if fps > 0 { _ = NSApplication.shared }
    do { try await capture(shell, core, windowID, URL(fileURLWithPath: args[4]), fps) }
    catch { fail("Capture error: \(error)") }
} else { fail("Requires macOS 13 or later") }
