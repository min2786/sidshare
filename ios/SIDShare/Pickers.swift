import PhotosUI
import SwiftUI
import VisionKit

/// 고른 사진. id는 사진 보관함에서 원본을 찾는 데 쓴다.
struct Picked {
    var id: String?
    var item: NSItemProvider
}

/// 사진·영상 고르기
struct PhotoPicker: UIViewControllerRepresentable {
    var done: ([Picked]) -> Void

    func makeUIViewController(context: Context) -> PHPickerViewController {
        var c = PHPickerConfiguration(photoLibrary: .shared())
        c.selectionLimit = 0
        c.preferredAssetRepresentationMode = .current
        let v = PHPickerViewController(configuration: c)
        v.delegate = context.coordinator
        return v
    }
    func updateUIViewController(_: PHPickerViewController, context _: Context) {}
    func makeCoordinator() -> C { C(done) }

    final class C: NSObject, PHPickerViewControllerDelegate {
        let done: ([Picked]) -> Void
        init(_ d: @escaping ([Picked]) -> Void) { done = d }
        func picker(_: PHPickerViewController, didFinishPicking r: [PHPickerResult]) { done(r.map { Picked(id: $0.assetIdentifier, item: $0.itemProvider) }) }
    }
}

struct FilePicker: UIViewControllerRepresentable {
    var done: ([URL]) -> Void

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let v = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
        v.allowsMultipleSelection = true
        v.delegate = context.coordinator
        return v
    }
    func updateUIViewController(_: UIDocumentPickerViewController, context _: Context) {}
    func makeCoordinator() -> C { C(done) }

    final class C: NSObject, UIDocumentPickerDelegate {
        let done: ([URL]) -> Void
        init(_ d: @escaping ([URL]) -> Void) { done = d }
        func documentPicker(_: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) { done(urls) }
        func documentPickerWasCancelled(_: UIDocumentPickerViewController) { done([]) }
    }
}

/// PC 화면의 QR 찍기
struct QRScanner: UIViewControllerRepresentable {
    static var available: Bool { DataScannerViewController.isSupported }
    var found: (String) -> Void

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let v = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], isHighlightingEnabled: true)
        v.delegate = context.coordinator
        return v
    }
    func updateUIViewController(_ v: DataScannerViewController, context _: Context) { try? v.startScanning() }
    func makeCoordinator() -> C { C(found) }

    final class C: NSObject, DataScannerViewControllerDelegate {
        let found: (String) -> Void
        private var used = false
        init(_ f: @escaping (String) -> Void) { found = f }
        func dataScanner(_: DataScannerViewController, didAdd items: [RecognizedItem], allItems _: [RecognizedItem]) {
            for case .barcode(let b) in items where !used {
                if let t = b.payloadStringValue, parseAddress(t)?.code != nil { used = true; found(t) }
            }
        }
    }
}
