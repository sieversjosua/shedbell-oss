import Foundation
import os

/// Keeps the Rust daemon (`Contents/Helpers/shedbell daemon`) running as a child of this app.
///
/// Running it as a child makes Shedbell.app the responsible process, so macOS attributes the
/// daemon's Screen Recording and Accessibility use to the one "Shedbell" identity.
/// Restarts after a crash with backoff; a daemon from an older install that still holds the
/// local port is stopped first (via `~/.shedbell/daemon.pid`).
@MainActor
final class DaemonSupervisor: ObservableObject {
    enum State: Equatable {
        case stopped
        case starting
        case running(pid: Int32)
        case backoff(seconds: Int, exitCode: Int32)
    }

    @Published private(set) var state: State = .stopped

    private let log = Logger(subsystem: "com.shedbell.mac", category: "daemon")
    private var process: Process?
    private var restartTask: Task<Void, Never>?
    private var failures = 0
    private var startedAt: Date?
    private var stopping = false

    nonisolated static let executable = Bundle.main.bundleURL.appending(path: "Contents/Helpers/shedbell")
    nonisolated static let configDirectory = FileManager.default.homeDirectoryForCurrentUser.appending(path: ".shedbell")
    nonisolated static let logFile = configDirectory.appending(path: "daemon.log")
    private nonisolated static let maxLogBytes = 5 * 1024 * 1024

    func start() {
        guard process == nil, restartTask == nil else { return }
        stopping = false
        restartTask = Task { [weak self] in
            await self?.stopStaleDaemon()
            self?.restartTask = nil
            self?.launch()
        }
    }

    /// Stops the daemon and starts a fresh one (needed after a Screen Recording grant: the
    /// capture permission of a running process is fixed at launch).
    func restart() {
        guard let process, process.isRunning else { start(); return }
        failures = 0
        process.terminate()
    }

    func stop() {
        stopping = true
        restartTask?.cancel()
        restartTask = nil
        guard let process, process.isRunning else { return }
        process.terminate()
        let deadline = Date().addingTimeInterval(2)
        while process.isRunning, Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
        }
    }

    private func launch() {
        guard !stopping else { return }
        let process = Process()
        process.executableURL = Self.executable
        process.arguments = ["daemon"]
        process.environment = ProcessInfo.processInfo.environment
        let output = Self.openLog()
        process.standardOutput = output
        process.standardError = output
        process.terminationHandler = { [weak self] finished in
            let code = finished.terminationStatus
            Task { @MainActor in self?.exited(code: code) }
        }
        state = .starting
        do {
            try process.run()
            self.process = process
            startedAt = Date()
            state = .running(pid: process.processIdentifier)
            log.info("daemon started (pid \(process.processIdentifier))")
        } catch {
            log.error("daemon failed to launch: \(error.localizedDescription)")
            exited(code: -1)
        }
    }

    private func exited(code: Int32) {
        process = nil
        if stopping {
            state = .stopped
            return
        }
        // A long healthy run resets the backoff; quick deaths grow it.
        if let startedAt, Date().timeIntervalSince(startedAt) > 60 { failures = 0 }
        failures += 1
        let delay = min(30, 1 << min(failures - 1, 5))
        state = .backoff(seconds: delay, exitCode: code)
        log.warning("daemon exited with \(code); restarting in \(delay)s")
        restartTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard let self, !Task.isCancelled else { return }
            if code == 3 { await self.stopStaleDaemon() }
            self.restartTask = nil
            self.launch()
        }
    }

    /// Terminates a daemon that is not our child but still owns the port (older bare install).
    private func stopStaleDaemon() async {
        guard (try? await LocalAPI().status()) != nil else { return }
        let pidFile = Self.configDirectory.appending(path: "daemon.pid")
        guard let text = try? String(contentsOf: pidFile, encoding: .utf8),
              let pid = Int32(text.trimmingCharacters(in: .whitespacesAndNewlines)),
              pid != ProcessInfo.processInfo.processIdentifier,
              Self.commandLine(of: pid).contains("shedbell") else {
            log.warning("port 8641 is busy but no stale Shedbell daemon was found")
            return
        }
        log.info("stopping stale daemon \(pid)")
        kill(pid, SIGTERM)
        for _ in 0..<40 where (try? await LocalAPI().status()) != nil {
            try? await Task.sleep(for: .milliseconds(100))
        }
    }

    private static func commandLine(of pid: Int32) -> String {
        let ps = Process()
        ps.executableURL = URL(fileURLWithPath: "/bin/ps")
        ps.arguments = ["-o", "command=", "-p", String(pid)]
        let pipe = Pipe()
        ps.standardOutput = pipe
        ps.standardError = FileHandle.nullDevice
        guard (try? ps.run()) != nil else { return "" }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        ps.waitUntilExit()
        return String(decoding: data, as: UTF8.self)
    }

    private static func openLog() -> FileHandle {
        let fm = FileManager.default
        try? fm.createDirectory(at: configDirectory, withIntermediateDirectories: true)
        if let size = try? fm.attributesOfItem(atPath: logFile.path)[.size] as? Int, size > maxLogBytes {
            let old = configDirectory.appending(path: "daemon.log.1")
            try? fm.removeItem(at: old)
            try? fm.moveItem(at: logFile, to: old)
        }
        if !fm.fileExists(atPath: logFile.path) {
            fm.createFile(atPath: logFile.path, contents: nil)
        }
        guard let handle = try? FileHandle(forWritingTo: logFile) else { return FileHandle.nullDevice }
        handle.seekToEndOfFile()
        return handle
    }
}
