import Foundation

/// JSON-RPC 2.0 server over stdin/stdout with newline-delimited messages.
///
/// Reads a line at a time from stdin, parses it as a `Request`, dispatches to
/// the `Router` from inside a detached child task (so concurrent requests do
/// not head-of-line block each other), and writes the encoded Response /
/// ErrorResponse back to stdout.
///
/// `Server` is a class (not an actor) on purpose: the reader loop calls the
/// synchronous blocking `read(2)` syscall and would otherwise hold actor
/// isolation across that block, starving handler child tasks. State accessed
/// from handlers (`router`) is itself an actor, and stdout writes are
/// serialized by `stdoutLock`.
final class Server {
    struct RequestIngress: Sendable {
        let receivedAt: ContinuousClock.Instant
        let input: InputLifetime
    }

    final class InputLifetime: @unchecked Sendable {
        private let lock = NSLock()
        private var closed = false
        private var submissions: [UInt64: CheckedContinuation<Bool, Never>] = [:]

        var isClosed: Bool { lock.withLock { closed } }

        func waitForSubmission(_ id: UInt64, ready: () -> Void) async -> Bool {
            await withCheckedContinuation { continuation in
                let registered = lock.withLock {
                    guard !closed, submissions[id] == nil else { return false }
                    submissions[id] = continuation
                    return true
                }
                guard registered else {
                    continuation.resume(returning: false)
                    return
                }
                ready()
                Task { [weak self] in
                    try? await Task.sleep(for: .seconds(5))
                    self?.decideSubmission(id, allowed: false)
                }
            }
        }

        func decideSubmission(_ id: UInt64, allowed: Bool) {
            let continuation = lock.withLock { submissions.removeValue(forKey: id) }
            continuation?.resume(returning: allowed)
        }

        func close() {
            let pending = lock.withLock {
                closed = true
                let pending = Array(submissions.values)
                submissions.removeAll()
                return pending
            }
            for continuation in pending { continuation.resume(returning: false) }
        }
    }

    private struct SubmissionReady: Encodable {
        let jsonrpc = "2.0"
        let method = "ax.reference_submission_ready"
        let params: Params

        struct Params: Encodable { let request_id: UInt64 }
    }

    private struct SubmissionDecision: Decodable {
        let jsonrpc: String
        let method: String
        let params: Params

        struct Params: Decodable {
            let request_id: UInt64
            let allowed: Bool
        }
    }

    @TaskLocal static var requestIngress: RequestIngress?
    @TaskLocal static var authorizeReferenceSubmission: (@Sendable () async -> Bool)?

    let router: Router
    private let stderr = FileHandle.standardError
    private let stdoutLock = NSLock()

    init(router: Router) {
        self.router = router
    }

    func run(onInputClosed: () async -> Void) async {
        let reader = LineReader(fileDescriptor: FileHandle.standardInput.fileDescriptor)
        let input = InputLifetime()
        // TaskGroup so all in-flight handlers finish before run() returns —
        // guarantees responses flush before the process exits on stdin close.
        await withTaskGroup(of: Void.self) { group in
            while let line = reader.nextLine() {
                if let decision = try? Codec.decode(line, as: SubmissionDecision.self),
                   decision.jsonrpc == "2.0", decision.method == "ax.reference_submission_decision" {
                    input.decideSubmission(decision.params.request_id, allowed: decision.params.allowed)
                    continue
                }
                let ingress = RequestIngress(receivedAt: ContinuousClock().now, input: input)
                group.addTask { [weak self] in
                    await Self.$requestIngress.withValue(ingress) {
                        await self?.handleLine(line)
                    }
                }
            }
            input.close()
            await onInputClosed()
            await group.waitForAll()
        }
        stderr.write("aleph-bridge: stdin closed, exiting\n".data(using: .utf8)!)
    }

    private func handleLine(_ line: Data) async {
        do {
            let req = try Codec.decode(line, as: Request.self)
            do {
                let result: JSONValue
                if req.method == "ax.act_on_reference_guarded", let input = Self.requestIngress?.input {
                    let id = req.id
                    result = try await Self.$authorizeReferenceSubmission.withValue({ [weak self] in
                        guard let self else { return false }
                        let allowed = await input.waitForSubmission(id) {
                            self.write(SubmissionReady(params: .init(request_id: id)))
                        }
                        return allowed && !input.isClosed
                    }) {
                        try await router.handle(method: req.method, params: req.params)
                    }
                } else {
                    result = try await router.handle(method: req.method, params: req.params)
                }
                write(Response(id: req.id, result: result))
            } catch let err as RpcError {
                write(ErrorResponse(id: req.id, error: err))
            } catch {
                write(ErrorResponse(
                    id: req.id,
                    error: RpcError(code: -32003, message: "\(error)", data: nil)
                ))
            }
        } catch {
            stderr.write("aleph-bridge: parse error: \(error)\n".data(using: .utf8)!)
            write(ErrorResponse(
                id: nil,
                error: RpcError(code: -32700, message: "\(error)", data: nil)
            ))
        }
    }

    private func write<T: Encodable>(_ msg: T) {
        guard let data = try? Codec.encode(msg) else { return }
        let stdout = FileHandle.standardOutput
        stdoutLock.lock()
        defer { stdoutLock.unlock() }
        do {
            try stdout.write(contentsOf: data)
        } catch {
            stderr.write("aleph-bridge: write failed: \(error)\n".data(using: .utf8)!)
        }
    }
}

/// Minimal POSIX line reader — reads bytes until `\n` from the given fd.
/// Uses `read(2)` directly so it composes well with the Rust client's
/// `tokio::process::Command` piping.
final class LineReader {
    private let fd: Int32
    private var buffer = Data()

    /// Hard cap on the partial-line buffer.
    ///
    /// The previous shape grew `buffer` without bound until `\n` arrived, so a
    /// hostile caller that wrote a JSON-RPC line with no terminator could pin
    /// the helper at hundreds of MB of `Data` — and a single hostile call is
    /// enough: a long-lived helper has no other reason to drop the connection.
    /// 64 MB is well past every method the helper serves (the largest
    /// `params` shape is a base64-encoded screenshot, capped at the desktop
    /// layer's 1.5 MB screenshot budget) and well under the threshold where
    /// `Data` itself becomes a memory-pressure risk.
    private static let maxBufferBytes = 64 * 1024 * 1024

    init(fileDescriptor fd: Int32) {
        self.fd = fd
    }

    func nextLine() -> Data? {
        // Drain complete lines already buffered.
        if let line = takeLineFromBuffer() {
            return line
        }
        var chunk = [UInt8](repeating: 0, count: 4096)
        while true {
            let n = read(fd, &chunk, chunk.count)
            if n < 0 {
                // Retry on EINTR; otherwise give up.
                if errno == EINTR { continue }
                return buffer.isEmpty ? nil : takeRemainderAsLine()
            }
            if n == 0 {
                return buffer.isEmpty ? nil : takeRemainderAsLine()
            }
            buffer.append(contentsOf: chunk.prefix(n))
            // The buffer overflowed the cap and still no terminator: the peer
            // is hostile (or buggy) and is feeding bytes we will never parse.
            // Discard what we have so far — the caller will see `EOF` on the
            // next iteration and tear the session down — rather than let the
            // helper's RSS climb forever. A legitimate caller never gets close:
            // the largest `params` shape is a base64 screenshot, and the desktop
            // layer caps that at 1.5 MB.
            if buffer.count > Self.maxBufferBytes {
                buffer.removeAll(keepingCapacity: false)
            }
            if let line = takeLineFromBuffer() {
                return line
            }
        }
    }

    private func takeLineFromBuffer() -> Data? {
        guard let idx = buffer.firstIndex(of: 0x0A) else { return nil }
        let line = buffer[buffer.startIndex..<idx]
        buffer.removeSubrange(buffer.startIndex...idx)
        return Data(line)
    }

    private func takeRemainderAsLine() -> Data {
        let line = buffer
        buffer.removeAll(keepingCapacity: false)
        return line
    }
}
