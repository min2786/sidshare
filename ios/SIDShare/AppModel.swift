import SwiftUI

@MainActor @Observable
final class AppModel {
    private(set) var peers: [Peer] = []
    /// 아래에서 올라오는 창에 보이는 PC (등록 또는 보낼 것 고르기)
    var open: Peer?
    /// 직접 연결 화면
    var manual = false
    private(set) var manualBusy = false
    var manualError: String?

    @ObservationIgnored private var finder: Finder!
    @ObservationIgnored private var active = false
    @ObservationIgnored private let device: String

    /// 연결된 PC, 처음 보는 PC, 꺼진 PC 순서
    var sorted: [Peer] {
        func rank(_ p: Peer) -> Int {
            switch p.status {
            case .on, .searching: 0
            case .new, .asking: 1
            case .off: 2
            }
        }
        return peers.sorted { (rank($0), $0.name, $0.id) < (rank($1), $1.name, $1.id) }
    }
    var busy: Bool { peers.contains(where: \.busy) }
    /// 등록한 PC는 있는데 지금 보이는 PC가 하나도 없음
    var alone: Bool { peers.allSatisfy { $0.status == .off } }

    init() {
        SendSession.cleanUp()
        let d = UserDefaults.standard
        device = d.string(forKey: "device") ?? UUID().uuidString
        d.set(device, forKey: "device")
        peers = Keychain.load().map { peer($0.id, $0.name, $0) }
        finder = Finder { [weak self] in self?.found($0) }
    }

    private func peer(_ id: String, _ name: String, _ pc: PC?, _ client: Client? = nil) -> Peer {
        Peer(id: id, name: name, pc: pc, device: device, client: client) { [weak self] in self?.save() }
    }

    private func save() { Keychain.save(peers.compactMap(\.pc).filter { $0.key != nil }) }

    // ── 앱이 켜져 있는 동안 ──

    func run(_ on: Bool) {
        active = on
        if on {
            finder.start()
            peers.forEach { $0.start() }
        } else {
            finder.stop()
            peers.forEach { $0.pause() }
        }
    }

    private func found(_ list: [Finder.Found]) {
        for f in list where !peers.contains(where: { $0.id == f.id }) {
            peers.append(peer(f.id, f.name, nil))
        }
        for p in peers { p.seen(list.first { $0.id == p.id }) }
        // 등록하지 않은 PC는 꺼지면 목록에서 뺀다
        let gone = peers.filter { $0.pc == nil && !$0.found }
        for p in gone {
            p.pause()
            if open === p { open = nil }
        }
        peers.removeAll { p in gone.contains { $0 === p } }
        if active { peers.forEach { $0.start() } }
    }

    /// PC를 누름: 처음이면 등록을 묻고, 연결돼 있으면 보낼 것을 고른다
    func pick(_ p: Peer) {
        switch p.status {
        case .new: p.ask()
        case .on: p.clearDone()
        case .asking: break
        case .searching, .off: return
        }
        open = p
    }

    func forget(_ p: Peer) {
        p.pause()
        p.endSending()
        p.receiving.forEach(p.endReceiving)
        peers.removeAll { $0 === p }
        save()
        // 켜져 있으면 처음 보는 PC로 다시 나타난다
        if active { finder.stop(); finder.start() }
    }

    /// 자동 찾기가 막힌 와이파이나 옛 버전 PC: 주소와 코드로 연결
    func connect(address: String, code: String?) {
        guard let a = parseAddress(address) else {
            manualError = "주소가 맞지 않아요. PC 화면에 보이는 주소를 그대로 넣으세요. (예: 192.168.0.24:53319)"
            return
        }
        guard let code = a.code ?? code, !code.isEmpty else { manualError = "PC 화면에 보이는 코드를 넣으세요."; return }
        manualError = nil
        manualBusy = true
        let c = Client(host: a.host, port: a.port)
        Task {
            defer { manualBusy = false }
            do {
                var r = try await c.join(code: code, device: device, name: UIDevice.current.name, quiet: false)
                while case .wait(let w) = r {
                    guard manual else { return }
                    try await Task.sleep(for: .seconds(1))
                    r = try await c.joinState(w, device: device)
                }
                guard case .ok(let pc) = r else { manualError = "PC에서 연결을 거절했어요."; return }
                peers.filter { $0.id == pc.id }.forEach { $0.pause() }
                peers.removeAll { $0.id == pc.id }
                let p = peer(pc.id, pc.name, pc, c)
                peers.append(p)
                save()
                manual = false
                if active { p.start(); finder.stop(); finder.start() }
            } catch {
                manualError = error as? APIError == .code
                    ? "코드가 맞지 않거나 시간이 지났어요. PC 화면의 새 코드를 넣으세요."
                    : "PC에 연결하지 못했어요. 같은 와이파이인지 확인하세요."
            }
        }
    }
}
