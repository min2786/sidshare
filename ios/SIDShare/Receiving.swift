import Photos
import SwiftUI
import UniformTypeIdentifiers

/// PC가 보낸 한 묶음을 받는 중
@MainActor @Observable
final class Receiving: Identifiable {
    enum Phase: Equatable { case running, done, stopped, failed(String) }

    let item: InboxItem
    private(set) var phase = Phase.stopped
    private(set) var bytes: Int64 = 0
    private(set) var count = 0
    /// 어디에 몇 개 저장했는지
    private(set) var photos = 0
    private(set) var files = 0
    @ObservationIgnored private var live: [Int: Int64] = [:]
    @ObservationIgnored private var base: Int64 = 0
    @ObservationIgnored private var task: Task<Void, Never>?

    nonisolated var id: String { item.id }
    var part: Double { item.total > 0 ? min(1, Double(bytes) / Double(item.total)) : 0 }

    init(_ i: InboxItem) { item = i }

    func stop() { task?.cancel() }

    func run(_ c: Client) {
        phase = .running
        task = Task {
            do {
                let list = try await c.inbox(id)
                let left = list.indices.filter { !list[$0].saved }
                base = list.filter(\.saved).reduce(0) { $0 + $1.size }
                count = list.count - left.count
                let need = left.reduce(0) { $0 + list[$1].size }
                guard Disk.free > need + 100_000_000 else { phase = .failed("아이폰 저장 공간이 부족해요"); return }
                try await withThrowingTaskGroup(of: Void.self) { g in
                    var it = left.makeIterator()
                    for _ in 0..<4 { if let i = it.next() { g.addTask { try await self.get(c, i, list[i]) } } }
                    while try await g.next() != nil { if let i = it.next() { g.addTask { try await self.get(c, i, list[i]) } } }
                }
                bytes = item.total
                phase = .done
            } catch {
                live = [:]
                // PC가 멈췄거나 연결이 끊김: 다시 목록에 보이면 이어서 받는다
                if error is APIError || error is URLError || error is CancellationError { phase = .stopped } else { phase = .failed("아이폰에 저장하지 못했어요") }
            }
        }
    }

    private func get(_ c: Client, _ i: Int, _ f: Client.InboxFile) async throws {
        let tmp = try await c.inboxGet(id, i) { n in Task { @MainActor in self.moved(i, n) } }
        if try await Disk.keep(tmp, name: f.name) { photos += 1 } else { files += 1 }
        live[i] = nil
        base += f.size
        count += 1
        bytes = base + live.values.reduce(0, +)
        try await c.inboxSaved(id, i)
    }

    private func moved(_ i: Int, _ n: Int64) {
        guard phase == .running else { return }
        live[i] = n
        let now = base + live.values.reduce(0, +)
        // 화면을 너무 자주 다시 그리지 않게
        if now - bytes > item.total / 200 { bytes = now }
    }
}

enum Disk {
    static var free: Int64 {
        (try? URL.documentsDirectory.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]).volumeAvailableCapacityForImportantUsage) ?? .max
    }

    /// 사진·영상은 '사진' 앱에, 나머지는 '파일' 앱에 저장한다. '사진' 앱에 넣었으면 true.
    static func keep(_ got: URL, name: String) async throws -> Bool {
        // '사진' 앱은 확장자가 맞는 파일만 받는다
        var tmp = got
        let ext = (name as NSString).pathExtension
        if !ext.isEmpty {
            tmp = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).\(ext)")
            try FileManager.default.moveItem(at: got, to: tmp)
        }
        if let t = UTType(filenameExtension: ext), photoTypes.contains(where: t.conforms),
           await PHPhotoLibrary.requestAuthorization(for: .addOnly) == .authorized,
           await addPhoto(tmp, t, (name as NSString).lastPathComponent) {
            try? FileManager.default.removeItem(at: tmp)
            return true
        }
        try file(tmp, name: name)
        return false
    }

    /// '사진' 앱이 받아 주는 형식. 나머지 이미지(PSD 등)는 파일로 둔다.
    private static let photoTypes: [UTType] = [.jpeg, .png, .heic, .heif, .gif, .tiff, .webP, .rawImage, .mpeg4Movie, .quickTimeMovie] + ["com.apple.m4v-video"].compactMap { UTType($0) }

    /// 원본 그대로 넣는다. 형식이 맞지 않으면 false.
    private static func addPhoto(_ url: URL, _ type: UTType, _ name: String) async -> Bool {
        do {
            try await PHPhotoLibrary.shared().performChanges {
                let o = PHAssetResourceCreationOptions()
                o.originalFilename = name
                o.uniformTypeIdentifier = type.identifier
                PHAssetCreationRequest.forAsset().addResource(with: type.conforms(to: .movie) ? .video : .photo, fileURL: url, options: o)
            }
            return true
        } catch { return false }
    }

    /// '파일' 앱에 보이는 폴더로 옮긴다. 폴더 구조는 유지하고, 이름이 겹치면 번호를 붙인다.
    private static func file(_ tmp: URL, name: String) throws {
        let fm = FileManager.default
        var parts = name.split(separator: "/").map(String.init).filter { $0 != ".." && $0 != "." }
        let last = parts.popLast() ?? "파일"
        let dir = parts.reduce(URL.documentsDirectory) { $0.appending(path: $1, directoryHint: .isDirectory) }
        try fm.createDirectory(at: dir, withIntermediateDirectories: true)
        let stem = (last as NSString).deletingPathExtension, ext = (last as NSString).pathExtension
        var to = dir.appending(path: last), n = 1
        while fm.fileExists(atPath: to.path) {
            to = dir.appending(path: ext.isEmpty ? "\(stem) (\(n))" : "\(stem) (\(n)).\(ext)")
            n += 1
        }
        try fm.moveItem(at: tmp, to: to)
    }
}
