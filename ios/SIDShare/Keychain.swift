import Foundation
import Security

/// 등록한 PC들을 키체인에 둔다 (이 아이폰에서만, 백업으로 옮겨지지 않음)
enum Keychain {
    private static let base: [CFString: Any] = [kSecClass: kSecClassGenericPassword, kSecAttrService: "com.sid.share.pc", kSecAttrAccount: "pcs"]

    static func load() -> [PC] {
        var out: CFTypeRef?
        let q = base.merging([kSecReturnData: true]) { $1 }
        guard SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess, let d = out as? Data else { return [] }
        return (try? JSONDecoder().decode([PC].self, from: d)) ?? []
    }

    static func save(_ pcs: [PC]) {
        guard let d = try? JSONEncoder().encode(pcs) else { return }
        let new: [CFString: Any] = [kSecValueData: d, kSecAttrAccessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
        if SecItemUpdate(base as CFDictionary, new as CFDictionary) == errSecItemNotFound {
            SecItemAdd(base.merging(new) { $1 } as CFDictionary, nil)
        }
    }
}
