import CryptoKit
import Foundation
import Security

enum DeviceKey {
    private enum Failure: Error {
        case invalidIdentity
        case security(OSStatus)
    }

    private static func read(_ file: URL) throws -> Data? {
        do {
            return try Data(contentsOf: file)
        } catch CocoaError.fileReadNoSuchFile {
            return nil
        }
    }

    private static func lookup(_ query: [String: Any]) throws -> Data? {
        var request = query
        request[kSecReturnData as String] = true
        var value: CFTypeRef?
        let status = SecItemCopyMatching(request as CFDictionary, &value)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw Failure.security(status) }
        guard let seed = value as? Data, seed.count == 64 else { throw Failure.invalidIdentity }
        return seed
    }

    static func load(in folder: URL) throws -> Data {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "io.beamspeak.identity",
            kSecAttrAccount as String: "device.v1",
        ]
        let legacy = folder.appending(path: "identity.key")
        let marker = folder.appending(path: "identity.sha256")
        let fingerprint = try read(marker)
        let old = try read(legacy)
        if let old, old.count != 32 { throw Failure.invalidIdentity }

        let seed: Data
        if let saved = try lookup(query) {
            seed = saved
        } else {
            guard fingerprint == nil else { throw Failure.invalidIdentity }
            let history = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
            if let old {
                seed = old + history
            } else {
                guard try read(folder.appending(path: "identity.alias")) == nil,
                    try read(folder.appending(path: "identity.key.room")) == nil,
                    try read(folder.appending(path: "identity.server")) == nil
                else { throw Failure.invalidIdentity }
                seed = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) } + history
            }
            var item = query
            item[kSecValueData as String] = seed
            item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            let status = SecItemAdd(item as CFDictionary, nil)
            guard status == errSecSuccess else { throw Failure.security(status) }
            guard try lookup(query) == seed else { throw Failure.invalidIdentity }
        }
        if let old, old != seed.prefix(32) { throw Failure.invalidIdentity }
        let digest = Data(SHA256.hash(data: seed))
        if let fingerprint {
            guard fingerprint == digest else { throw Failure.invalidIdentity }
        } else {
            try digest.write(to: marker, options: .atomic)
        }
        if old != nil { try FileManager.default.removeItem(at: legacy) }
        return seed
    }
}
