import Foundation
import os

/// 보낼 파일 하나 (앱 임시 폴더의 사본. 다 보내면 지운다)
struct OutFile: Sendable {
    var url: URL
    var name: String
    var size: Int64
}

/// 파일 한 묶음 보내기. 끊기면 PC가 받은 곳부터 이어서 보낸다.
final class UploadJob: Sendable {
    let files: [OutFile]
    let total: Int64

    struct Active: Identifiable { var id: Int; var name: String; var part: Double }
    private struct S {
        var offs: [Int64]
        var live: [Int: Int64] = [:]
        var done: [Bool]
        var problem: String?
    }
    private let s: OSAllocatedUnfairLock<S>

    /// 작은 파일이 많을 때 왕복 대기 시간을 줄이려고 함께 보내는 수
    static let parallel = 5

    init(_ files: [OutFile]) {
        self.files = files
        total = files.reduce(0) { $0 + $1.size }
        s = .init(initialState: S(offs: files.map { _ in 0 }, done: files.map { _ in false }))
    }

    var sent: Int64 { s.withLock { s in min(total, s.offs.reduce(0, +) + s.live.values.reduce(0, +)) } }
    var doneCount: Int { s.withLock { $0.done.count { $0 } } }
    /// 연결 문제로 다시 시도하는 중이면 이유
    var problem: String? { s.withLock { $0.problem } }
    var active: [Active] {
        s.withLock { s in
            s.live.sorted { $0.key < $1.key }.map { i, n in
                Active(id: i, name: files[i].name, part: files[i].size > 0 ? Double(s.offs[i] + n) / Double(files[i].size) : 1)
            }
        }
    }

    /// 모두 보내고 PC의 저장 위치를 돌려준다. 취소되거나 등록이 풀리면 오류로 끝난다.
    func run(_ client: Client, login: @Sendable () async throws -> Void) async throws -> String {
        let day = Self.today()
        var wait = 1.0
        while true {
            try Task.checkCancellation()
            let before = sent
            do {
                // 저장 폴더는 날짜별이라, 자정을 넘기면 남은 파일만 새로 시작한다
                let all = Array(files.indices)
                let idx = Self.today() == day ? all : s.withLock { s in all.filter { !s.done[$0] } }
                let r = try await client.startUpload(idx.map { files[$0] })
                guard r.offsets.count == idx.count else { throw APIError.status(0) }
                try await sendAll(client, r, idx)
                return r.dest
            } catch APIError.auth {
                do { try await login() }
                catch let e as APIError { throw e }
                catch {}
                continue
            } catch let e as CocoaError {
                throw e // 보낼 파일을 읽지 못함: 다시 해도 같다
            } catch {
                try Task.checkCancellation()
                let why = if case APIError.disk(let m) = error { "PC에 저장하지 못했어요: \(m)" } else { "PC와 연결이 끊겼어요. 다시 연결되면 멈춘 곳부터 이어서 보내요." }
                s.withLock { $0.live = [:]; $0.problem = why }
            }
            if sent > before { wait = 1 }
            try await Task.sleep(for: .seconds(wait))
            wait = min(wait * 2, 4)
        }
    }

    private func sendAll(_ client: Client, _ r: Client.UpRes, _ idx: [Int]) async throws {
        let todo: [(at: Int, file: Int)] = s.withLock { s in
            var out: [(Int, Int)] = []
            for (at, i) in idx.enumerated() where !s.done[i] {
                s.offs[i] = r.offsets[at]
                out.append((at, i))
            }
            return out
        }
        try await withThrowingTaskGroup(of: Void.self) { g in
            var it = todo.makeIterator()
            for _ in 0..<Self.parallel {
                if let n = it.next() { g.addTask { try await self.send(client, r.id, n.at, n.file) } }
            }
            while try await g.next() != nil {
                if let n = it.next() { g.addTask { try await self.send(client, r.id, n.at, n.file) } }
            }
        }
    }

    private func send(_ client: Client, _ id: String, _ at: Int, _ i: Int) async throws {
        let f = files[i]
        var off = s.withLock { $0.offs[i] }
        // 빈 파일도 한 번은 보내야 PC가 끝난 것으로 안다
        while off < f.size || f.size == 0 {
            s.withLock { $0.live[i] = 0 }
            defer { s.withLock { _ = $0.live.removeValue(forKey: i) } }
            let got = try await client.put(f, id: id, idx: at, off: off) { n in
                self.s.withLock { if $0.live[i] != nil { $0.live[i] = n } }
            }
            off = got
            s.withLock { $0.offs[i] = got; $0.problem = nil }
            if f.size == 0 { break }
        }
        s.withLock { $0.offs[i] = f.size; $0.done[i] = true; $0.problem = nil }
        try? FileManager.default.removeItem(at: f.url)
    }

    private static func today() -> DateComponents {
        Calendar.current.dateComponents([.year, .month, .day], from: .now)
    }
}
