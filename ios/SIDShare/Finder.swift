import Foundation
import Network

/// 같은 와이파이에서 SID Share를 켜 둔 PC 찾기 (Bonjour)
@MainActor
final class Finder {
    struct Found: Equatable { var id: String; var name: String; var ips: [String]; var port: Int }

    private var browser: NWBrowser?
    private let changed: ([Found]) -> Void

    init(_ changed: @escaping ([Found]) -> Void) { self.changed = changed }

    func start() {
        guard browser == nil else { return }
        let b = NWBrowser(for: .bonjourWithTXTRecord(type: "_sidshare._tcp", domain: nil), using: .tcp)
        b.browseResultsChangedHandler = { [weak self] results, _ in
            let list = results.compactMap { r -> Found? in
                guard case .bonjour(let t) = r.metadata, let id = t["id"], !id.isEmpty, let port = t["port"].flatMap(Int.init), 1...65535 ~= port else { return nil }
                return Found(id: id, name: t["name"] ?? "PC", ips: (t["ip"] ?? "").split(separator: ",").map(String.init), port: port)
            }
            MainActor.assumeIsolated { self?.changed(list) }
        }
        b.stateUpdateHandler = { [weak self] s in
            MainActor.assumeIsolated {
                switch s {
                case .failed: self?.stop(); self?.start()
                default: break
                }
            }
        }
        browser = b
        b.start(queue: .main)
    }

    func stop() {
        browser?.cancel()
        browser = nil
    }

    /// PC가 알려 준 주소들(유선·무선·VPN 등) 가운데 가장 먼저 연결되는 것. 모두 막혀 있으면 nil이다.
    nonisolated static func reach(_ ips: [String], _ port: Int) async -> String? {
        await withTaskGroup(of: String?.self) { g in
            for ip in ips { g.addTask { await open(ip, port) ? ip : nil } }
            for await ip in g { if let ip { g.cancelAll(); return ip } }
            return nil
        }
    }

    private nonisolated static func open(_ ip: String, _ port: Int) async -> Bool {
        let c = NWConnection(host: .init(ip), port: .init(integerLiteral: UInt16(port)), using: .tcp)
        defer { c.cancel() }
        let ready = AsyncStream<Bool> { s in
            c.stateUpdateHandler = { st in
                switch st {
                case .ready: s.yield(true)
                // 거절된 연결은 '기다림'으로 온다
                case .waiting, .failed, .cancelled: s.yield(false)
                default: break
                }
            }
            c.start(queue: .global())
            DispatchQueue.global().asyncAfter(deadline: .now() + 3) { s.yield(false) }
        }
        for await ok in ready { return ok }
        return false
    }
}
