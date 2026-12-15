import Darwin
import Foundation
import Network

/// Whether Tailscale's VPN is up on this iPhone: a tunnel interface with a tailnet (CGNAT) address.
enum TailnetInterface {
    /// Whether Tailscale on this iPhone still handles traffic: its own resolver at 100.100.100.100
    /// answers a DNS query. Seen in the field: the app says Connected while the tunnel passes
    /// nothing, and every shed looks unreachable. `nil` when the check itself couldn't run.
    static func isPassingTraffic(timeout: TimeInterval = 1.5) async -> Bool? {
        guard isUp() else { return false }
        return await withCheckedContinuation { continuation in
            let connection = NWConnection(host: "100.100.100.100", port: 53, using: .udp)
            let queue = DispatchQueue(label: "shedbell.tailnet-probe")
            var finished = false
            let finish: (Bool?) -> Void = { answer in
                queue.async {
                    guard !finished else { return }
                    finished = true
                    connection.cancel()
                    continuation.resume(returning: answer)
                }
            }
            connection.stateUpdateHandler = { state in
                switch state {
                case .ready:
                    connection.send(content: dnsQuery, completion: .contentProcessed { error in
                        if error != nil { finish(nil) }
                    })
                    connection.receiveMessage { data, _, _, _ in finish(data?.isEmpty == false) }
                case .failed: finish(nil)
                default: break
                }
            }
            connection.start(queue: queue)
            queue.asyncAfter(deadline: .now() + timeout) {
                finish(false)
            }
        }
    }

    /// A DNS query for `ts.net` (type A). Any reply, even NXDOMAIN, proves the resolver is alive.
    private static let dnsQuery: Data = {
        var bytes: [UInt8] = [0x5B, 0xE1, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
        for label in ["ts", "net"] {
            bytes.append(UInt8(label.utf8.count))
            bytes.append(contentsOf: label.utf8)
        }
        bytes += [0x00, 0x00, 0x01, 0x00, 0x01]
        return Data(bytes)
    }()

    static func isUp() -> Bool {
        var list: UnsafeMutablePointer<ifaddrs>?
        // Unknown counts as up: never blame Tailscale without evidence.
        guard getifaddrs(&list) == 0, let first = list else { return true }
        defer { freeifaddrs(list) }
        for entry in sequence(first: first, next: { $0.pointee.ifa_next }) {
            guard let address = entry.pointee.ifa_addr, address.pointee.sa_family == UInt8(AF_INET),
                  let rawName = entry.pointee.ifa_name, String(cString: rawName).hasPrefix("utun")
            else { continue }
            let ip = address.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
                UInt32(bigEndian: $0.pointee.sin_addr.s_addr)
            }
            if ip & 0xFFC0_0000 == 0x6440_0000 { return true } // 100.64.0.0/10
        }
        return false
    }
}
