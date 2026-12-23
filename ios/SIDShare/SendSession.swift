import Photos
import SwiftUI
import UniformTypeIdentifiers

/// '보내기' 한 번. 고른 파일을 꺼내는 일과 보내는 일을 겹쳐서, 다 꺼내기 전에 보내기 시작한다.
@MainActor @Observable
final class SendSession {
    private(set) var picked = 0
    private(set) var prepared = 0
    private(set) var skipped = 0
    private(set) var job: UploadJob?
    private(set) var dest = ""
    private(set) var finished = false
    private(set) var failure: String?

    private var pastBytes: Int64 = 0
    private var pastFiles = 0
    private var ready: [OutFile] = []
    private var queue: [UploadJob] = []
    private var preparing = 0
    private var firstCut = true
    private var tasks: [Task<Void, Never>] = []
    private var sending = false
    private let client: Client
    private let login: @Sendable () async throws -> Void

    init(_ client: Client, login: @escaping @Sendable () async throws -> Void) {
        self.client = client
        self.login = login
    }

    var running: Bool { !finished && failure == nil }

    // 화면이 주기적으로 읽는 값
    var sentBytes: Int64 { pastBytes + (job?.sent ?? 0) }
    var totalBytes: Int64 { pastBytes + (job?.total ?? 0) + waitingBytes }
    var sentFiles: Int { pastFiles + (job?.doneCount ?? 0) }
    private var waitingBytes: Int64 { queue.reduce(0) { $0 + $1.total } + ready.reduce(0) { $0 + $1.size } }

    private nonisolated static let staging = FileManager.default.temporaryDirectory.appending(path: "outgoing", directoryHint: .isDirectory)
    /// 여러 PC로 동시에 보낼 수 있어서 사본을 묶음마다 따로 둔다
    private let dir = staging.appending(path: UUID().uuidString, directoryHint: .isDirectory)
    /// 사진 앱에서 고른 것만 있으면 '사진', 아니면 '파일'
    private(set) var noun = "사진"

    /// 진행률. 아직 꺼내지 못한 파일은 지금까지의 평균 크기로 어림한다.
    var part: Double {
        guard prepared > 0, totalBytes > 0 else { return 0 }
        return min(1, Double(sentBytes) / (Double(totalBytes) * Double(picked - skipped) / Double(prepared)))
    }
    /// 꺼내 두고 아직 못 보낸 양이 이보다 많으면 잠시 기다린다 (저장 공간을 아끼려고)
    private static let maxStaged: Int64 = 2_000_000_000

    /// 지난 실행에서 남은 사본 지우기
    static func cleanUp() { try? FileManager.default.removeItem(at: staging) }

    func add(photos: [Picked]) {
        nonisolated(unsafe) let photos = photos
        prepare(photos.count) { [dir] i in 
            // 선택 창은 JPEG를 다시 압축해서 주므로, 볼 수 있으면 보관함의 원본을 쓴다
            if let id = photos[i].id, let f = try? await Self.original(id, dir) { return f }
            return try await Self.export(photos[i].item, dir)
        }
    }

    func add(files: [URL]) {
        noun = "파일"
        prepare(files.count) { [dir] i in try Self.adopt(files[i], dir, move: true) }
    }

    private func prepare(_ n: Int, _ load: @escaping @Sendable (Int) async throws -> OutFile) {
        guard n > 0 else { return }
        picked += n
        preparing += 1
        tasks.append(Task {
            await withTaskGroup(of: OutFile?.self) { g in
                var next = 0
                func more() { if next < n { let i = next; next += 1; g.addTask { try? await load(i) } } }
                for _ in 0..<4 { more() }
                while let f = await g.next() {
                    if Task.isCancelled { break }
                    if let f { ready.append(f); prepared += 1 } else { skipped += 1 }
                    cut(last: false)
                    while waitingBytes > Self.maxStaged, !Task.isCancelled { try? await Task.sleep(for: .milliseconds(200)) }
                    more()
                }
            }
            preparing -= 1
            guard !Task.isCancelled else { return }
            cut(last: preparing == 0)
            if !sending { finish() }
        })
    }

    /// 꺼낸 파일을 묶어 보내기로 넘긴다. 첫 묶음은 작게 잘라 빨리 시작한다.
    private func cut(last: Bool) {
        let bytes = ready.reduce(0) { $0 + $1.size }
        let (n, b): (Int, Int64) = firstCut ? (30, 200_000_000) : (200, 1_000_000_000)
        guard !ready.isEmpty, last || ready.count >= n || bytes >= b else { return }
        firstCut = false
        queue.append(UploadJob(ready))
        ready = []
        send()
    }

    private func send() {
        guard !sending else { return }
        sending = true
        tasks.append(Task {
            defer { sending = false }
            while !queue.isEmpty {
                let j = queue.removeFirst()
                job = j
                do { dest = try await j.run(client, login: login) }
                catch is CancellationError { return }
                catch {
                    guard !Task.isCancelled else { return }
                    failure = switch error {
                    case APIError.auth: "PC에서 이 아이폰의 등록이 해제됐어요. 목록에서 PC를 눌러 다시 등록하세요."
                    case APIError.wrongPC: "PC를 찾지 못했어요. 잠시 뒤 다시 보내세요."
                    default: "아이폰에서 파일을 읽지 못했어요. 다시 골라 주세요."
                    }
                    stop()
                    return
                }
                job = nil
                pastBytes += j.total
                pastFiles += j.files.count
            }
            sending = false
            if preparing == 0 { finish() }
        })
    }

    private func finish() {
        guard !finished, ready.isEmpty, queue.isEmpty, job == nil else { return }
        finished = true
        try? FileManager.default.removeItem(at: dir)
    }

    func stop() {
        tasks.forEach { $0.cancel() }
        queue = []
        ready = []
        try? FileManager.default.removeItem(at: dir)
    }

    // ── 파일 꺼내기 ──

    /// 사진 보관함의 원본 파일. 편집한 사진이면 편집한 결과를 준다. 접근을 허용하지 않은 사진이면 nil.
    private nonisolated static func original(_ id: String, _ dir: URL) async throws -> OutFile? {
        guard [.authorized, .limited].contains(PHPhotoLibrary.authorizationStatus(for: .readWrite)),
              let a = PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject else { return nil }
        let all = PHAssetResource.assetResources(for: a)
        let kinds: [PHAssetResourceType] = a.mediaType == .video ? [.fullSizeVideo, .video] : [.fullSizePhoto, .photo]
        guard let r = kinds.lazy.compactMap({ k in all.first { $0.type == k } }).first else { return nil }
        // 편집본은 이름이 모두 같아서 원래 이름을 쓴다
        let first = all.first { $0.type == kinds[1] }?.originalFilename ?? r.originalFilename
        let name = (first as NSString).deletingPathExtension + "." + (r.originalFilename as NSString).pathExtension
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let to = dir.appending(path: UUID().uuidString)
        let o = PHAssetResourceRequestOptions()
        o.isNetworkAccessAllowed = true // iCloud에만 있는 사진
        try await PHAssetResourceManager.default().writeData(for: r, toFile: to, options: o)
        let size = try FileManager.default.attributesOfItem(atPath: to.path)[.size] as? Int64 ?? 0
        return OutFile(url: to, name: name.precomposedStringWithCanonicalMapping, size: size)
    }

    /// 선택 창이 준 파일을 꺼낸다
    private nonisolated static func export(_ p: NSItemProvider, _ dir: URL) async throws -> OutFile {
        let type = p.registeredTypeIdentifiers.first { id in
            guard let t = UTType(id) else { return false }
            return t.conforms(to: .movie) || t.conforms(to: .image)
        }
        guard let type else { throw CocoaError(.fileReadUnsupportedScheme) }
        return try await withCheckedThrowingContinuation { c in
            _ = p.loadFileRepresentation(forTypeIdentifier: type) { url, e in
                // url은 이 블록이 끝나면 사라진다
                c.resume(with: Result {
                    guard let url else { throw e ?? CocoaError(.fileReadUnknown) }
                    return try adopt(url, dir, move: false)
                })
            }
        }
    }

    /// 보낼 사본을 임시 폴더에 둔다. 같은 디스크에서는 복제라서 거의 바로 끝난다.
    private nonisolated static func adopt(_ url: URL, _ dir: URL, move: Bool) throws -> OutFile {
        let fm = FileManager.default
        try fm.createDirectory(at: dir, withIntermediateDirectories: true)
        let to = dir.appending(path: UUID().uuidString)
        if move { try fm.moveItem(at: url, to: to) } else { try fm.copyItem(at: url, to: to) }
        let size = try fm.attributesOfItem(atPath: to.path)[.size] as? Int64 ?? 0
        return OutFile(url: to, name: url.lastPathComponent.precomposedStringWithCanonicalMapping, size: size)
    }
}
