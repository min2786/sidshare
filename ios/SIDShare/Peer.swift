import SwiftUI

/// 목록에 보이는 PC 한 대. 앱이 켜져 있는 동안 스스로 연결을 유지한다.
@MainActor @Observable
final class Peer: Identifiable {
    enum Status { case searching, new, asking, on, off }

    let id: String
    private(set) var name: String
    private(set) var status = Status.searching
    private(set) var pc: PC?
    /// 이 PC로 보내는 중이거나 방금 보낸 것
    private(set) var sending: SendSession?
    /// 이 PC에서 받는 중이거나 방금 받은 것
    private(set) var receiving: [Receiving] = []
    @ObservationIgnored private var refused: Set<String> = []
    var notice: String?

    @ObservationIgnored let client: Client
    @ObservationIgnored private var near: Finder.Found?
    @ObservationIgnored private var loop: Task<Void, Never>?
    @ObservationIgnored private var wait: String?
    @ObservationIgnored private var rev: Int?
    /// 저장된 등록을 PC가 더는 모름
    @ObservationIgnored private var expired = false
    @ObservationIgnored private var hasAddress: Bool
    @ObservationIgnored private let device: String
    @ObservationIgnored private let changed: () -> Void

    var registered: Bool { pc?.key != nil && !expired }
    var found: Bool { near != nil }

    init(id: String, name: String, pc: PC?, device: String, client: Client? = nil, changed: @escaping () -> Void) {
        self.id = id
        self.name = name
        self.pc = pc
        self.device = pc?.device ?? device
        self.client = client ?? Client(host: pc?.host ?? "0.0.0.0", port: pc?.port ?? 53319)
        self.changed = changed
        hasAddress = pc != nil
        // 코드로 직접 연결한 옛 버전 PC는 이미 연결돼 있다
        if client != nil { status = .on }
    }

    /// 주변 찾기 결과. 주소가 바뀌었으면 새 주소로 옮긴다.
    func seen(_ f: Finder.Found?) {
        guard near != f else { return }
        near = f
        if let f {
            if name != f.name { name = f.name }
            if loop != nil { restart() }
        }
    }

    func start() { if loop == nil { restart() } }

    func pause() {
        loop?.cancel()
        loop = nil
    }

    private func restart() {
        loop?.cancel()
        loop = Task { [weak self] in
            await self?.locate()
            while !Task.isCancelled, let self {
                let delay = await self.step()
                try? await Task.sleep(for: .seconds(delay))
            }
        }
    }

    private func locate() async {
        guard let near, let ip = await Finder.reach(near.ips, near.port), !Task.isCancelled else { return }
        client.move(host: ip, port: near.port)
        hasAddress = true
        if pc != nil, pc?.host != ip || pc?.port != near.port {
            pc?.host = ip
            pc?.port = near.port
            changed()
        }
    }

    /// 한 번 묻고, 다음까지 쉴 시간(초)을 돌려준다
    private func step() async -> Double {
        guard hasAddress else {
            status = .searching
            await locate()
            return hasAddress ? 0 : 2
        }
        do {
            if status == .on || registered { return try await sync() }
            return try await greet()
        } catch {
            guard !Task.isCancelled else { return 0 }
            if error as? APIError == .auth {
                // 등록이 풀렸거나, 옛 버전 PC가 다시 켜짐
                expired = true
                status = .new
                if near == nil { status = .off; notice = "연결이 끊겼어요. PC와 다시 연결하세요." }
                return 1
            }
            if status != .asking { status = .off }
            await locate()
            return 2
        }
    }

    private func sync() async throws -> Double {
        let s: Client.State
        do { s = try await client.state(rev: status == .on ? rev : nil) }
        catch APIError.auth { try await login(); s = try await client.state(rev: nil) }
        try Task.checkCancellation()
        status = .on
        if name != s.pc { name = s.pc; pc?.name = s.pc; changed() }
        // 등록한 PC가 보낸 것은 묻지 않고 받는다
        for i in s.inbox ?? [] {
            if refused.contains(i.id) { try? await client.inboxNo(i.id) } else { receive(i) }
        }
        rev = s.rev
        return s.rev == nil ? 4 : 0.05 // 새 PC는 응답을 붙잡고 기다려 준다
    }

    func login() async throws {
        guard let pc, pc.key != nil else { throw APIError.auth }
        _ = try await client.login(pc)
    }

    /// 처음 보는 PC에 이 아이폰이 있다고 알리고, 허용되면 등록을 마친다
    private func greet() async throws -> Double {
        var r: Client.Join
        let quiet = status != .asking
        let first = wait == nil
        if let wait {
            do { r = try await client.joinState(wait, device: device) }
            catch APIError.status(404) {
                self.wait = nil
                return 0
            }
        } else {
            r = try await client.join(device: device, name: UIDevice.current.name, quiet: quiet)
        }
        try Task.checkCancellation()
        switch r {
        case .wait(let w):
            wait = w
            if first, quiet, status == .asking {
                // 조용히 알리는 사이에 등록을 눌렀으면 PC에 다시 묻는다
                status = .new
                ask()
            }
            if status != .asking { status = .new }
            return status == .asking ? 1 : 2
        case .no:
            wait = nil
            status = .new
            notice = "\(name)에서 연결을 거절했어요."
            return 3
        case .ok(let p):
            wait = nil
            pc = p
            expired = false
            status = .on
            notice = nil
            changed()
            return 0
        }
    }

    /// 처음 한 번: PC 화면에 허용을 묻는다
    func ask() {
        guard status == .new else { return }
        status = .asking
        notice = nil
        let w = wait
        Task {
            var n: String?
            if let w, case .wait(let x)? = try? await client.join(device: device, name: UIDevice.current.name, quiet: false, wait: w) { n = x }
            if status == .asking { wait = n }
        }
    }

    /// 허용을 기다리다 그만두기. PC에는 다시 '보이기만 하는' 상태가 된다.
    func cancelAsk() {
        notice = nil
        guard status == .asking else { return }
        wait = nil
        status = .new
    }

    // ── 보내기·받기 ──

    var busy: Bool { sending?.running == true || receiving.contains { $0.phase == .running } }

    func send(photos: [Picked]) { if !photos.isEmpty { current().add(photos: photos) } }
    func send(files: [URL]) { if !files.isEmpty { current().add(files: files) } }

    private func current() -> SendSession {
        if let s = sending, s.running { return s }
        let s = SendSession(client) { [weak self] in try await self?.login() }
        sending = s
        return s
    }

    /// 보내기 취소, 또는 끝난 표시 지우기
    func endSending() {
        sending?.stop()
        sending = nil
    }

    private func receive(_ i: InboxItem) {
        let r: Receiving
        if let old = receiving.first(where: { $0.id == i.id }) {
            guard old.phase == .stopped else { return }
            r = old
        } else {
            receiving.removeAll { $0.phase == .done }
            r = Receiving(i)
            receiving.append(r)
        }
        r.run(client)
    }

    /// 받기 취소, 또는 끝난 표시 지우기
    func endReceiving(_ r: Receiving) {
        receiving.removeAll { $0 === r }
        guard r.phase != .done else { return }
        r.stop()
        refused.insert(r.id)
        Task { try? await client.inboxNo(r.id) }
    }

    /// 끝난 표시 지우기 (새로 고르러 들어갈 때)
    func clearDone() {
        if sending?.finished == true { sending = nil }
        receiving.removeAll { $0.phase == .done }
    }
}
