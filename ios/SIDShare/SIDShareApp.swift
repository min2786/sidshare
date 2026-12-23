import SwiftUI

@main
struct SIDShareApp: App {
    @State private var model = AppModel()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            RootView(model: model)
                .preferredColorScheme(.light)
                .onChange(of: phase, initial: true) { if phase != .inactive { model.run(phase == .active) } }
        }
    }
}
