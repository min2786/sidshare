import CryptoKit
import Foundation
import os

/// 연결한 PC 정보 (키체인에 저장)
struct PC: Codable, Equatable {
    /// PC 앱의 고유 ID (옛 버전이면 주소)
    var id: String
    var host: String
    var port: Int
    var name: String
    var device: String
    /// 재접속용 비밀 키. PC 앱이 등록을 지원하지 않는 옛 버전이면 없다.
    var key: String?
}

enum APIError: Error, Equatable {
    case code            // 코드가 틀렸거나 끝남
    case denied          // PC에서 거절
    case auth            // 토큰·등록이 더는 유효하지 않음
    case wrongPC         // 같은 주소에 다른 PC가 있음
    case disk(String)    // PC 저장 실패
    case status(Int)
}

/// PC가 이 아이폰으로 보낸 작업
struct InboxItem: Decodable, Hashable, Identifiable {
    var id: String
    var title: String
    var files: Int
    var total: Int64
}

/// PC 앱(phone.rs)의 HTTP API
final class Client: Sendable {
    private let at: OSAllocatedUnfairLock<(host: String, port: Int)>
    private let token = OSAllocatedUnfairLock<String?>(initialState: nil)

    static let session: URLSession = {
        let c = URLSessionConfiguration.ephemeral
        c.httpAdditionalHeaders = ["User-Agent": "SIDShare/1.0 (iPhone)"]
        c.httpMaximumConnectionsPerHost = 8
        c.timeoutIntervalForRequest = 20
        c.timeoutIntervalForResource = 24 * 3600
        c.allowsCellularAccess = false
        c.urlCache = nil
        return URLSession(configuration: c)
    }()

    init(host: String, port: Int) {
        at = .init(initialState: (host, port))
    }

    var host: String { at.withLock { $0.host } }
    var port: Int { at.withLock { $0.port } }
    /// PC의 주소가 바뀌면 전송 중에도 새 주소로 이어 간다
    func move(host: String, port: Int) { at.withLock { $0 = (host, port) } }

    func request(_ method: String, _ path: String, query: [String: String] = [:]) -> URLRequest {
        var u = URLComponents()
        u.scheme = "http"
        u.host = host
        u.port = port
        u.path = path
        if !query.isEmpty { u.queryItems = query.map { .init(name: $0.key, value: $0.value) } }
        var r = URLRequest(url: u.url!)
        r.httpMethod = method
        if let t = token.withLock({ $0 }) { r.setValue(t, forHTTPHeaderField: "x-sid") }
        return r
    }

    private struct Fail: Decodable { var error: String? }

    static func check(_ data: Data, _ res: URLResponse) throws {
        switch (res as? HTTPURLResponse)?.statusCode ?? 0 {
        case 200..<300: return
        case 401: throw APIError.auth
        case 403: throw APIError.code
        case 507: throw APIError.disk((try? JSONDecoder().decode(Fail.self, from: data))?.error ?? "공간 부족")
        case let s: throw APIError.status(s)
        }
    }

    private func call<T: Decodable>(_ method: String, _ path: String, query: [String: String] = [:], _ body: (some Encodable)? = Optional<String>.none) async throws -> T {
        var r = request(method, path, query: query)
        r.timeoutInterval = 10
        if let body {
            r.httpBody = try JSONEncoder().encode(body)
            r.setValue("application/json", forHTTPHeaderField: "content-type")
        }
        let (d, res) = try await Self.session.data(for: r)
        try Self.check(d, res)
        return try JSONDecoder().decode(T.self, from: d)
    }

    // ── 연결 ──

    private struct JoinReq: Encodable { var code, device, name: String; var app = true; var quiet: Bool; var wait: String? }
    private struct JoinRes: Decodable { var token, pc, pc_id, key, wait, state: String? }

    enum Join { case wait(String), ok(PC), no }

    /// 연결 요청. quiet면 PC 목록에만 보이고, 아니면 PC에 허용을 묻는다.
    func join(code: String = "", device: String, name: String, quiet: Bool, wait: String? = nil) async throws -> Join {
        try joined(await call("POST", "/api/join", JoinReq(code: code, device: device, name: name, quiet: quiet, wait: wait)), device, wait)
    }

    func joinState(_ wait: String, device: String) async throws -> Join {
        try joined(await call("GET", "/api/join/\(wait)"), device, wait)
    }

    private func joined(_ r: JoinRes, _ device: String, _ wait: String?) throws -> Join {
        if let t = r.token {
            token.withLock { $0 = t }
            return .ok(PC(id: r.pc_id ?? "\(host):\(port)", host: host, port: port, name: r.pc ?? "PC", device: device, key: r.key))
        }
        if r.state == "no" { return .no }
        guard let w = r.wait ?? wait else { throw APIError.status(0) }
        return .wait(w)
    }

    private struct AuthStart: Encodable { var device: String }
    private struct Nonce: Decodable { var nonce: String; var pc_id: String? }
    private struct AuthReq: Encodable { var device, nonce, cnonce, mac: String }
    private struct AuthRes: Decodable { var token, pc, proof: String }

    /// 등록한 키로 다시 연결한다. 키는 보내지 않고, PC가 같은 키를 아는지도 확인한다. PC 이름을 돌려준다.
    func login(_ pc: PC) async throws -> String {
        guard let hex = pc.key, let raw = Data(hex: hex) else { throw APIError.auth }
        let key = SymmetricKey(data: raw)
        let n: Nonce
        do { n = try await call("POST", "/api/auth/start", AuthStart(device: pc.device)) }
        catch APIError.status(404) { throw APIError.wrongPC }
        guard n.pc_id == pc.id else { throw APIError.wrongPC }
        let mine = UUID().uuidString
        let mac = HMAC<SHA256>.authenticationCode(for: Data("sidshare-app-v1\n\(n.nonce)\n\(mine)\n\(pc.device)".utf8), using: key)
        let r: AuthRes = try await call("POST", "/api/auth", AuthReq(device: pc.device, nonce: n.nonce, cnonce: mine, mac: Data(mac).hex))
        guard let proof = Data(hex: r.proof),
              HMAC<SHA256>.isValidAuthenticationCode(proof, authenticating: Data("sidshare-pc-v1\n\(n.nonce)\n\(mine)\n\(r.token)".utf8), using: key)
        else { throw APIError.wrongPC }
        token.withLock { $0 = r.token }
        return r.pc
    }

    // ── 상태·올리기 ──

    struct State: Decodable { var pc: String; var inbox: [InboxItem]?; var rev: Int? }
    /// rev가 그대로면 PC가 새 소식이 생길 때까지 몇 초 기다렸다 답한다
    func state(rev: Int?) async throws -> State { try await call("GET", "/api/state", query: rev.map { ["rev": String($0)] } ?? [:]) }

    struct InboxFile: Decodable { var name: String; var size: Int64; var saved: Bool }
    private struct InboxFiles: Decodable { var files: [InboxFile] }
    func inbox(_ id: String) async throws -> [InboxFile] { (try await call("GET", "/api/inbox/\(id)") as InboxFiles).files }
    private struct Nothing: Decodable {}
    func inboxSaved(_ id: String, _ i: Int) async throws { let _: Nothing = try await call("POST", "/api/inbox/\(id)/\(i)") }
    func inboxNo(_ id: String) async throws { let _: Nothing = try await call("POST", "/api/inbox/\(id)/no") }
    func inboxGet(_ id: String, _ i: Int, got: @escaping @Sendable (Int64) -> Void) async throws -> URL { try await fetch(request("GET", "/api/inbox/\(id)/\(i)"), got: got) }

    private struct UpReq: Encodable {
        struct F: Encodable { var name: String; var size: Int64 }
        var files: [F]
    }
    struct UpRes: Decodable { var id: String; var offsets: [Int64]; var dest: String }

    func startUpload(_ files: [OutFile]) async throws -> UpRes {
        try await call("POST", "/api/up", UpReq(files: files.map { .init(name: $0.name, size: $0.size) }))
    }

    private struct Len: Decodable { var len: Int64 }

    /// 파일을 off부터 끝까지 보낸다. 메모리에 올리지 않고 디스크에서 바로 읽는다. PC가 받은 크기를 돌려준다.
    func put(_ f: OutFile, id: String, idx: Int, off: Int64, sent: @escaping @Sendable (Int64) -> Void) async throws -> Int64 {
        var r = request("PUT", "/api/up/\(id)/\(idx)", query: ["off": String(off)])
        r.setValue("application/octet-stream", forHTTPHeaderField: "content-type")
        let watch = SendWatch(sent)
        let (d, res): (Data, URLResponse)
        if off == 0 {
            (d, res) = try await Self.session.upload(for: r, fromFile: f.url, delegate: watch)
        } else {
            guard let s = Self.tail(f.url, off) else { throw CocoaError(.fileReadNoSuchFile) }
            watch.again = { Self.tail(f.url, off) }
            r.httpBodyStream = s
            r.setValue(String(f.size - off), forHTTPHeaderField: "content-length")
            (d, res) = try await Self.session.data(for: r, delegate: watch)
        }
        if (res as? HTTPURLResponse)?.statusCode != 409 { try Self.check(d, res) }
        return try JSONDecoder().decode(Len.self, from: d).len
    }

    private static func tail(_ url: URL, _ off: Int64) -> InputStream? {
        let s = InputStream(url: url)
        s?.setProperty(NSNumber(value: off), forKey: .fileCurrentOffsetKey)
        return s
    }

    // ── 받기 ──

    /// PC의 파일을 받는다. 끊기면 받은 데까지 이어서 다시 받는다.
    private func fetch(_ r: URLRequest, got: @escaping @Sendable (Int64) -> Void) async throws -> URL {
        let watch = GetWatch(got)
        var resume: Data?
        var tries = 0
        while true {
            do {
                let (url, res) = if let resume {
                    try await Self.session.download(resumeFrom: resume, delegate: watch)
                } else {
                    try await Self.session.download(for: r, delegate: watch)
                }
                do { try Self.check(Data(), res) } catch { try? FileManager.default.removeItem(at: url); throw error }
                return url
            } catch let e as URLError where e.code != .cancelled && tries < 6 {
                resume = e.downloadTaskResumeData
                tries += 1
                try await Task.sleep(for: .seconds(min(tries, 4)))
            }
        }
    }
}

private final class SendWatch: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    let sent: @Sendable (Int64) -> Void
    var again: (() -> InputStream?)?
    init(_ sent: @escaping @Sendable (Int64) -> Void) { self.sent = sent }
    func urlSession(_: URLSession, task _: URLSessionTask, didSendBodyData _: Int64, totalBytesSent: Int64, totalBytesExpectedToSend _: Int64) { sent(totalBytesSent) }
    func urlSession(_: URLSession, task _: URLSessionTask, needNewBodyStream done: @escaping @Sendable (InputStream?) -> Void) { done(again?()) }
}

private final class GetWatch: NSObject, URLSessionDownloadDelegate, Sendable {
    let got: @Sendable (Int64) -> Void
    init(_ got: @escaping @Sendable (Int64) -> Void) { self.got = got }
    func urlSession(_: URLSession, downloadTask _: URLSessionDownloadTask, didWriteData _: Int64, totalBytesWritten: Int64, totalBytesExpectedToWrite _: Int64) { got(totalBytesWritten) }
    func urlSession(_: URLSession, downloadTask _: URLSessionDownloadTask, didFinishDownloadingTo _: URL) {}
}

extension Data {
    var hex: String { map { String(format: "%02x", $0) }.joined() }
    init?(hex: String) {
        let c = Array(hex.utf8)
        guard c.count % 2 == 0 else { return nil }
        var d = Data(capacity: c.count / 2)
        for i in stride(from: 0, to: c.count, by: 2) {
            guard let b = UInt8(String(decoding: c[i...i + 1], as: UTF8.self), radix: 16) else { return nil }
            d.append(b)
        }
        self = d
    }
}

/// QR 주소나 손으로 넣은 주소에서 (IP, 포트, 코드) 꺼내기
func parseAddress(_ text: String) -> (host: String, port: Int, code: String?)? {
    var t = text.trimmingCharacters(in: .whitespacesAndNewlines)
    if !t.contains("://") { t = "http://" + t }
    guard let u = URLComponents(string: t), u.scheme == "http", let host = u.host else { return nil }
    let p = host.split(separator: ".", omittingEmptySubsequences: false)
    guard p.count == 4, p.allSatisfy({ UInt8($0) != nil }) else { return nil }
    let parts = u.path.split(separator: "/")
    return (host, u.port ?? 53319, parts.count == 2 && parts[0] == "j" ? String(parts[1]) : nil)
}
