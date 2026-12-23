import Photos
import SwiftUI

extension Color {
    init(rgb: UInt32) { self.init(red: Double(rgb >> 16 & 255) / 255, green: Double(rgb >> 8 & 255) / 255, blue: Double(rgb & 255) / 255) }
    static let ink = Color(rgb: 0x2B2D2F), muted = Color(rgb: 0x5F6368), line = Color(rgb: 0xE3E5DF), paper = Color(rgb: 0xF6F7F3)
    static let lime = Color(rgb: 0x8CC63F), pick = Color(rgb: 0xF5FAEA), warn = Color(rgb: 0xA4500B), bad = Color(rgb: 0xB42318)
    static let fill = Color(rgb: 0xF1F3EE), track = Color(rgb: 0xECEEE7), good = Color(rgb: 0x3F6610)
}
let brand = LinearGradient(colors: [.lime, Color(rgb: 0xF4D312)], startPoint: .leading, endPoint: .trailing)

struct MainButton: ButtonStyle {
    var color = Color.ink, text = Color.white
    @Environment(\.isEnabled) private var on
    func makeBody(configuration c: Configuration) -> some View {
        c.label.font(.body.weight(.semibold))
            .foregroundStyle(text)
            .frame(maxWidth: .infinity, minHeight: 54)
            .background(color, in: .rect(cornerRadius: 16))
            .opacity(!on ? 0.45 : c.isPressed ? 0.75 : 1)
            .contentShape(.rect)
    }
}

struct Tile: View {
    var off = false
    var body: some View {
        Image(systemName: "display").font(.title3).foregroundStyle(off ? Color.muted : .ink)
            .frame(width: 48, height: 48).background(off ? Color.track : .fill, in: .rect(cornerRadius: 14))
            .accessibilityHidden(true)
    }
}

struct CloseButton: View {
    var label: String, action: () -> Void
    var body: some View {
        Button(action: action) {
            Image(systemName: "xmark").font(.subheadline.weight(.semibold)).foregroundStyle(Color.ink)
                .frame(width: 44, height: 44).background(Color.fill, in: .circle)
        }
        .buttonStyle(.plain).accessibilityLabel(label)
    }
}

// ── 기기 목록 ──

struct RootView: View {
    @Bindable var model: AppModel
    /// 켜자마자 '안 보여요'가 번쩍이지 않게 잠깐 기다린다
    @State private var waited = false

    var body: some View {
        let empty = model.peers.isEmpty
        GeometryReader { g in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    VStack(alignment: .leading, spacing: 4) {
                        Image("Logo").resizable().scaledToFit().frame(height: 24).accessibilityLabel("SID").padding(.bottom, 16)
                        Text("기기").font(.largeTitle.bold()).accessibilityAddTraits(.isHeader)
                        Text(empty ? "PC를 찾고 있어요" : "같은 와이파이에 있는 PC").font(.subheadline).foregroundStyle(Color.muted)
                    }
                    .padding(.horizontal, 4).padding(.bottom, 24)
                    if empty {
                        EmptyList(model: model, waited: waited)
                    } else {
                        VStack(spacing: 10) { ForEach(model.sorted) { PeerRow(model: model, peer: $0) } }
                        Spacer(minLength: 24)
                        Group {
                            if model.alone { Button("PC가 안 보이면 주소로 직접 연결") { model.manual = true }.fontWeight(.semibold).foregroundStyle(Color.ink).frame(minHeight: 44) }
                            else { Text(model.busy ? "끝날 때까지 앱을 켜 두세요" : "PC에서도 이 아이폰이 목록에 보여요") }
                        }
                        .font(.footnote).foregroundStyle(Color.muted).frame(maxWidth: .infinity)
                    }
                }
                .padding(16).frame(maxWidth: 560, minHeight: g.size.height, alignment: .top).frame(maxWidth: .infinity)
            }
        }
        .foregroundStyle(Color.ink)
        .background(Color.paper)
        .sheet(item: $model.open) { PeerSheet(peer: $0) { model.open = nil } }
        .sheet(isPresented: $model.manual) { ManualView(model: model) }
        .onChange(of: model.busy, initial: true) { UIApplication.shared.isIdleTimerDisabled = model.busy }
        .task { try? await Task.sleep(for: .seconds(3)); waited = true }
    }
}

struct EmptyList: View {
    var model: AppModel, waited: Bool
    var body: some View {
        Image(systemName: "display").font(.system(size: 88, weight: .ultraLight)).foregroundStyle(Color.muted)
            .symbolEffect(.pulse)
            .frame(maxWidth: .infinity, minHeight: 200).background(Color.track, in: .rect(cornerRadius: 24))
            .accessibilityHidden(true)
        if waited {
            VStack(alignment: .leading, spacing: 8) {
                Text("아직 PC가 안 보여요").font(.title3.bold()).padding(.bottom, 4)
                ForEach(["PC에서 SID Share를 켜 주세요.", "아이폰과 PC가 같은 와이파이인지 확인하세요.", "아이폰 설정에서 ‘로컬 네트워크’를 켜 주세요."], id: \.self) { t in
                    HStack(alignment: .firstTextBaseline, spacing: 8) { Text("•").accessibilityHidden(true); Text(t) }.foregroundStyle(Color.muted)
                }
            }
            .padding(.horizontal, 4).padding(.vertical, 24)
            Spacer(minLength: 0)
            Button("아이폰 설정 열기") { UIApplication.shared.open(URL(string: UIApplication.openSettingsURLString)!) }.buttonStyle(MainButton())
            Button("주소로 직접 연결") { model.manual = true }.buttonStyle(MainButton(color: .clear, text: .ink)).padding(.top, 10)
        }
    }
}

struct PeerRow: View {
    var model: AppModel, peer: Peer

    private var state: (text: String, color: Color) {
        switch peer.status {
        case .on: ("연결됨", .good)
        case .new: (peer.pc == nil ? "눌러서 등록 · 처음 한 번만" : "눌러서 다시 등록", .warn)
        case .asking: ("PC에서 ‘허용’을 눌러 주세요", .warn)
        case .searching: ("연결하는 중", .muted)
        case .off: ("꺼져 있어요", .muted)
        }
    }

    var body: some View {
        // 진행률은 관찰하지 않고 일정하게 읽어서 화면을 덜 그린다
        TimelineView(.periodic(from: .now, by: peer.busy ? 0.25 : 3600)) { _ in
            let works = works
            // 하나면 이름 옆에, 둘 이상이면 각각 한 줄로
            let one = works.count == 1 ? works[0] : nil
            let off = peer.status == .off && works.isEmpty
            VStack(alignment: .leading, spacing: 16) {
                HStack(spacing: 14) {
                    Button { model.pick(peer) } label: {
                        HStack(spacing: 14) {
                            Tile(off: off)
                            VStack(alignment: .leading, spacing: 1) {
                                Text(peer.name).font(.headline).lineLimit(1)
                                Text(one?.text ?? (works.isEmpty ? state.text : "보내고 받기")).font(.subheadline).foregroundStyle(one.map { $0.bad ? .bad : .good } ?? state.color)
                            }
                            Spacer(minLength: 0)
                            if works.isEmpty, peer.status == .on || peer.status == .new {
                                Image(systemName: "chevron.right").font(.subheadline.weight(.semibold)).foregroundStyle(Color(rgb: 0x8A8F88)).accessibilityHidden(true)
                            }
                        }
                        .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                    if let one { WorkMark(work: one) }
                }
                ForEach(works) { w in
                    if one == nil {
                        HStack { Text(w.text).font(.subheadline).foregroundStyle(w.bad ? Color.bad : .good); Spacer(minLength: 8); WorkMark(work: w) }
                    }
                    if w.hasBody { WorkBody(work: w) }
                }
            }
            .padding(16)
            .background(off ? .clear : .white, in: .rect(cornerRadius: 20))
            .overlay(RoundedRectangle(cornerRadius: 20).strokeBorder(off ? Color(rgb: 0xC9CDC1) : .line, style: .init(lineWidth: 1, dash: off ? [4, 3] : [])))
        }
        .contextMenu {
            if peer.pc != nil { Button("등록 지우기", systemImage: "trash", role: .destructive) { model.forget(peer) } }
        }
    }

    private var works: [Work] {
        var out: [Work] = []
        if let s = peer.sending {
            let n = s.picked - s.skipped
            var w = Work(id: "send", text: "\(s.noun) \(n)개 보내는 중", close: "보내기 취소") { peer.endSending() }
            if let f = s.failure {
                w.text = "보내지 못했어요"; w.note = f; w.bad = true; w.close = "닫기"
            } else if s.finished {
                w.text = s.sentFiles > 0 ? "\(s.noun) \(s.sentFiles)개 보냈어요" : "보내지 못했어요"
                w.done = s.sentFiles > 0; w.bad = !w.done; w.close = "닫기"
                if s.skipped > 0 { w.note = "\(s.skipped)개는 아이폰에서 꺼내지 못했어요. iCloud에만 있는 사진일 수 있어요." }
            } else {
                w.part = s.part; w.count = "\(s.sentFiles) / \(n)개"; w.note = s.job?.problem
            }
            out.append(w)
        }
        for r in peer.receiving {
            var w = Work(id: r.id, text: "\(r.item.title) 받는 중", close: "받기 취소") { peer.endReceiving(r) }
            switch r.phase {
            case .running: w.part = r.part; w.count = "\(r.count) / \(r.item.files)개"
            case .stopped: w.text = "받기가 잠시 멈췄어요"; w.part = r.part; w.count = "\(r.count) / \(r.item.files)개"
            case .failed(let m): w.text = m; w.bad = true; w.close = "닫기"
            case .done:
                w.text = "\(r.item.files)개 받았어요"; w.done = true; w.close = "닫기"; w.photos = r.photos > 0; w.files = r.files > 0
                w.note = [r.photos > 0 ? "사진·영상 \(r.photos)개는 ‘사진’ 앱에" : nil, r.files > 0 ? "파일 \(r.files)개는 ‘파일’ 앱에" : nil].compactMap(\.self).joined(separator: ", ") + " 저장했어요."
            }
            out.append(w)
        }
        return out
    }
}

/// 한 줄에 보여 줄 보내기 또는 받기
struct Work: Identifiable {
    var id: String, text: String, close: String, end: () -> Void
    var part: Double?, count = "", note: String?
    var bad = false, done = false, photos = false, files = false
    var hasBody: Bool { part != nil || note != nil }

    init(id: String, text: String, close: String, end: @escaping () -> Void) {
        (self.id, self.text, self.close, self.end) = (id, text, close, end)
    }
}

struct WorkMark: View {
    var work: Work
    var body: some View {
        if work.done {
            Button(action: work.end) {
                Image(systemName: "checkmark").font(.subheadline.bold()).foregroundStyle(Color.ink)
                    .frame(width: 32, height: 32).background(Color.lime, in: .circle).frame(width: 44, height: 44)
            }
            .buttonStyle(.plain).accessibilityLabel("완료 표시 지우기")
        } else { CloseButton(label: work.close, action: work.end) }
    }
}

struct WorkBody: View {
    var work: Work
    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let p = work.part {
                Capsule().fill(Color.track).frame(height: 10)
                    .overlay(alignment: .leading) { GeometryReader { g in Capsule().fill(brand).frame(width: g.size.width * min(1, max(0, p))) } }
                    .accessibilityHidden(true)
                HStack { Text(work.count); Spacer(); Text("\(Int(p * 100))%") }
                    .font(.subheadline.monospacedDigit()).foregroundStyle(Color.muted)
            }
            if let n = work.note { Text(n).font(.subheadline).fixedSize(horizontal: false, vertical: true) }
            if work.photos || work.files {
                HStack(spacing: 8) {
                    if work.photos { open("사진 열기", "photos-redirect://") }
                    if work.files { open("파일 열기", "shareddocuments://" + URL.documentsDirectory.path(percentEncoded: true)) }
                }
                .padding(.top, 6)
            }
        }
    }
    private func open(_ t: String, _ url: String) -> some View {
        Button { if let u = URL(string: url) { UIApplication.shared.open(u) } } label: {
            Text(t).font(.subheadline.weight(.semibold)).frame(maxWidth: .infinity, minHeight: 46).background(Color.fill, in: .rect(cornerRadius: 14)).contentShape(.rect)
        }
        .buttonStyle(.plain)
    }
}

// ── PC를 누르면 ──

struct PeerSheet: View {
    var peer: Peer, close: () -> Void
    @State private var height: CGFloat = 320
    /// 등록하러 연 창은 등록이 끝나면 닫는다
    @State private var registering = false

    var body: some View {
        Group {
            if registering { RegisterView(peer: peer, close: close) } else { SendPicker(peer: peer, close: close) }
        }
        .padding(.horizontal, 20).padding(.top, 28).padding(.bottom, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        .foregroundStyle(Color.ink)
        .presentationDetents([.height(height)])
        .presentationCornerRadius(28)
        .presentationBackground(.white)
        .onAppear { registering = peer.status != .on }
        .onChange(of: peer.status) { if registering, peer.status == .on { close() } }
        .onDisappear { if registering { peer.cancelAsk() } }
    }
}

struct RegisterView: View {
    var peer: Peer, close: () -> Void
    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 14) {
                Image(systemName: "iphone").font(.system(size: 44, weight: .light))
                HStack(spacing: 6) { ForEach([0x8CC63F, 0xBFCB2B, 0xF4D312] as [UInt32], id: \.self) { Circle().fill(Color(rgb: $0)).frame(width: 8, height: 8) } }
                Image(systemName: "display").font(.system(size: 52, weight: .light))
            }
            .frame(maxWidth: .infinity, minHeight: 112).background(Color.pick, in: .rect(cornerRadius: 20)).accessibilityHidden(true)
            .padding(.bottom, 16)
            if peer.status == .asking || peer.notice == nil {
                Text("\(peer.name)에서 ‘허용’을 눌러 주세요").font(.title2.bold())
                Text("한 번만 허용하면 다음부터는 앱을 켤 때 자동으로 연결돼요.").foregroundStyle(Color.muted)
                Button("취소", action: close).buttonStyle(MainButton(color: .fill, text: .ink)).padding(.top, 16)
            } else {
                Text("등록하지 못했어요").font(.title2.bold())
                Text(peer.notice ?? "").foregroundStyle(Color.muted)
                Button("다시 요청") { peer.ask() }.buttonStyle(MainButton()).padding(.top, 16)
                Button("닫기", action: close).buttonStyle(MainButton(color: .fill, text: .ink))
            }
        }
    }
}

struct SendPicker: View {
    var peer: Peer, close: () -> Void
    @State private var photos = false
    @State private var files = false

    var body: some View {
        VStack(alignment: .leading, spacing: 22) {
            HStack(spacing: 14) {
                Tile()
                VStack(alignment: .leading, spacing: 0) {
                    Text(peer.name).font(.title2.bold()).lineLimit(1)
                    Text(peer.status == .on ? "연결됨" : "연결이 끊겼어요").font(.subheadline).foregroundStyle(peer.status == .on ? Color.good : .warn)
                }
                Spacer(minLength: 0)
                CloseButton(label: "닫기", action: close)
            }
            HStack(spacing: 10) {
                big("사진·영상", "원본 그대로", "photo", true) {
                    Task {
                        // 처음 한 번 묻는다. 허용하지 않아도 고른 사진은 보낼 수 있다.
                        _ = await PHPhotoLibrary.requestAuthorization(for: .readWrite)
                        photos = true
                    }
                }
                big("파일", "여러 개 한 번에", "doc", false) { files = true }
            }
            Text("고르면 바로 보내기 시작해요.").font(.subheadline).foregroundStyle(Color.muted)
        }
        .sheet(isPresented: $photos) { PhotoPicker { photos = false; if !$0.isEmpty { peer.send(photos: $0); close() } }.ignoresSafeArea() }
        .sheet(isPresented: $files) { FilePicker { files = false; if !$0.isEmpty { peer.send(files: $0); close() } }.ignoresSafeArea() }
    }

    private func big(_ t: String, _ sub: String, _ icon: String, _ dark: Bool, _ go: @escaping () -> Void) -> some View {
        Button(action: go) {
            VStack(alignment: .leading, spacing: 0) {
                Image(systemName: icon).font(.title)
                Spacer(minLength: 16)
                Text(t).font(.headline)
                Text(sub).font(.subheadline).foregroundStyle(dark ? Color(rgb: 0xD5D8D0) : .muted)
            }
            .foregroundStyle(dark ? .white : Color.ink)
            .padding(18).frame(maxWidth: .infinity, minHeight: 148, alignment: .leading)
            .background(dark ? Color.ink : .fill, in: .rect(cornerRadius: 20)).contentShape(.rect)
        }
        .buttonStyle(.plain)
    }
}

// ── 자동으로 안 보일 때: 주소와 코드로 연결 ──

struct ManualView: View {
    var model: AppModel
    @AppStorage("address") private var address = ""
    @State private var code = ""
    @State private var scanning = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("직접 연결").font(.title2.bold())
                Text("PC의 SID Share에서 ‘휴대폰과 주고받기’를 열고, 화면에 보이는 주소와 코드를 넣으세요.").font(.subheadline).foregroundStyle(Color.muted)
                if let m = model.manualError { Text(m).font(.subheadline).foregroundStyle(Color.bad) }
                TextField("주소 (192.168.0.24:53319)", text: $address)
                    .keyboardType(.numbersAndPunctuation).textContentType(.none).field()
                TextField("코드 (XXXX-XXXX)", text: $code)
                    .textInputAutocapitalization(.characters).field()
                Button(model.manualBusy ? "PC에서 ‘허용’을 누르세요…" : "연결") { model.connect(address: address, code: code) }
                    .buttonStyle(MainButton())
                    .disabled(model.manualBusy || address.isEmpty || (code.isEmpty && parseAddress(address)?.code == nil))
                if QRScanner.available {
                    Button("QR 찍기") { scanning = true }.buttonStyle(MainButton(color: .track, text: .ink))
                }
                Button("닫기") { model.manual = false }.buttonStyle(MainButton(color: .clear, text: .ink))
            }
            .padding(20).padding(.top, 12)
        }
        .foregroundStyle(Color.ink).background(Color.paper)
        .sheet(isPresented: $scanning) {
            QRScanner { t in scanning = false; model.connect(address: t, code: nil) }.ignoresSafeArea()
        }
    }
}

private extension View {
    func field() -> some View {
        autocorrectionDisabled().font(.body.monospacedDigit()).padding(.horizontal, 16).frame(height: 54)
            .background(.white, in: .rect(cornerRadius: 16))
            .overlay(RoundedRectangle(cornerRadius: 16).stroke(Color(rgb: 0xD9DCD3)))
    }
}
