import CryptoKit
import Foundation
import OrchardStreamCore
import Security

struct PairingIdentity {
    let identity: SecIdentity
    let credential: Data
    /// SHA-256 of this host's leaf certificate: the pairing v2 channel binding.
    let fingerprint: Data

    init(keyFile: String = "orchardpane.key", pin: String? = nil) throws {
        let directory = URL(fileURLWithPath: keyFile + ".identity", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: directory.path)
        let archive = directory.appendingPathComponent("identity.p12")
        let passwordFile = directory.appendingPathComponent("archive-password")
        Self.retireLegacyIdentity(directory: directory, archive: archive, passwordFile: passwordFile, keyFile: keyFile)
        if !FileManager.default.fileExists(atPath: archive.path) {
            var passwordBytes = [UInt8](repeating: 0, count: 32)
            guard SecRandomCopyBytes(kSecRandomDefault, passwordBytes.count, &passwordBytes) == errSecSuccess else {
                throw HostError.network("could not generate identity archive password")
            }
            guard
                FileManager.default.createFile(
                    atPath: passwordFile.path,
                    contents: Data(Data(passwordBytes).base64EncodedString().utf8), attributes: [.posixPermissions: 0o600])
            else {
                throw HostError.network("could not protect identity archive")
            }
            let certificate = directory.appendingPathComponent("host.pem")
            let privateKey = directory.appendingPathComponent("private.pem")
            defer { try? FileManager.default.removeItem(at: privateKey) }
            // macOS ships LibreSSL, whose default `req -x509` output is an X.509 v1
            // certificate. rustls (the desktop client) rejects v1, so ask for a v3
            // certificate by giving it an extension section.
            let config = directory.appendingPathComponent("openssl.cnf")
            defer { try? FileManager.default.removeItem(at: config) }
            let configText = """
                [req]
                distinguished_name = dn
                x509_extensions = v3
                prompt = no
                [dn]
                CN = OrchardPane Paired Host
                [v3]
                basicConstraints = critical,CA:FALSE
                keyUsage = critical,digitalSignature,keyEncipherment
                extendedKeyUsage = serverAuth
                """
            guard
                FileManager.default.createFile(
                    atPath: config.path, contents: Data(configText.utf8),
                    attributes: [.posixPermissions: 0o600])
            else {
                throw HostError.network("could not write the certificate request configuration")
            }
            try Self.run([
                "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", privateKey.path,
                "-out", certificate.path, "-days", "3650", "-config", config.path,
            ])
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: privateKey.path)
            try Self.run([
                "pkcs12", "-export", "-in", certificate.path, "-inkey", privateKey.path,
                "-out", archive.path, "-passout", "file:" + passwordFile.path,
            ])
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: archive.path)
        }
        let archivePassword = try String(contentsOf: passwordFile, encoding: .utf8)
        var items: CFArray?
        var importOptions: [String: Any] = [kSecImportExportPassphrase as String: archivePassword]
        if #available(macOS 15, *) {
            importOptions[kSecImportToMemoryOnly as String] = true
        } else {
            throw HostError.unsupported("paired TLS hosts require macOS 15 or later")
        }
        let status = SecPKCS12Import(
            try Data(contentsOf: archive) as CFData,
            importOptions as CFDictionary, &items)
        guard status == errSecSuccess,
            let first = (items as? [[String: Any]])?.first,
            let reference = first[kSecImportItemIdentity as String]
        else { throw HostError.network("could not load private TLS identity (\(status))") }
        guard CFGetTypeID(reference as CFTypeRef) == SecIdentityGetTypeID() else {
            throw HostError.network("invalid imported TLS identity")
        }
        // SecPKCS12Import returns untyped CF references. The type ID is checked
        // above, so this downcast cannot fail; `unsafeDowncast` says that
        // without a force cast that SwiftLint has to allow.
        let identity = unsafeDowncast(reference as AnyObject, to: SecIdentity.self)
        var certificate: SecCertificate?
        guard SecIdentityCopyCertificate(identity, &certificate) == errSecSuccess, let certificate else {
            throw HostError.network("TLS identity has no certificate")
        }
        let fingerprint = Data(SHA256.hash(data: SecCertificateCopyData(certificate) as Data))
        let credential: Data
        if let pin {
            let token = Data(SHA256.hash(data: Data(("orchardpane-token-pin:" + pin).utf8)))
            credential = fingerprint + token
        } else if FileManager.default.fileExists(atPath: keyFile) {
            guard let existing = PairingCode.key(from: try String(contentsOfFile: keyFile, encoding: .utf8)),
                TLSParameters.constantTimeEqual(Data(existing.prefix(32)), fingerprint)
            else {
                throw HostError.network(
                    "pairing file does not match the TLS identity; move the old pairing file aside and pair clients again")
            }
            credential = existing
        } else {
            var token = [UInt8](repeating: 0, count: 32)
            guard SecRandomCopyBytes(kSecRandomDefault, token.count, &token) == errSecSuccess else {
                throw HostError.network("could not generate pairing token")
            }
            credential = fingerprint + Data(token)
            guard
                FileManager.default.createFile(
                    atPath: keyFile, contents: Data((credential.base64EncodedString() + "\n").utf8), attributes: [.posixPermissions: 0o600])
            else {
                throw HostError.network("could not write private pairing file")
            }
        }
        try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: keyFile)
        self.identity = identity
        self.credential = credential
        self.fingerprint = fingerprint
    }

    /// Identities generated before the X.509 v3 fix hold a v1 certificate that
    /// rustls rejects. Move them aside so a fresh v3 identity and pairing file are
    /// made; clients then have to pair again, which is logged. The old files are
    /// kept with a `.v1` suffix rather than deleted.
    private static func retireLegacyIdentity(directory: URL, archive: URL, passwordFile: URL, keyFile: String) {
        let manager = FileManager.default
        let certificate = directory.appendingPathComponent("host.pem")
        guard manager.fileExists(atPath: archive.path),
            let pem = try? String(contentsOf: certificate, encoding: .utf8),
            let der = derFromPEM(pem), isLegacyV1(der)
        else { return }
        log("TLS identity uses an old X.509 v1 certificate; regenerating it. Clients must pair again with the new pairing file.")
        for url in [archive, passwordFile, certificate] {
            let backup = url.appendingPathExtension("v1")
            try? manager.removeItem(at: backup)
            do { try manager.moveItem(at: url, to: backup) } catch {
                log("could not move \(url.lastPathComponent) aside: \(error.localizedDescription)")
            }
        }
        if manager.fileExists(atPath: keyFile) {
            let backup = URL(fileURLWithPath: keyFile + ".v1")
            try? manager.removeItem(at: backup)
            do { try manager.moveItem(at: URL(fileURLWithPath: keyFile), to: backup) } catch {
                log("could not move the pairing file aside: \(error.localizedDescription)")
            }
        }
    }

    static func derFromPEM(_ pem: String) -> Data? {
        let body = pem.split(separator: "\n").filter { !$0.hasPrefix("-----") }.joined()
        return Data(base64Encoded: body)
    }

    /// A v1 certificate's TBSCertificate starts with the serial INTEGER; v2/v3 start
    /// with the explicit [0] version field.
    static func isLegacyV1(_ der: Data) -> Bool {
        let bytes = [UInt8](der)
        func skipHeader(at index: Int) -> Int? {
            guard index + 1 < bytes.count else { return nil }
            let first = bytes[index + 1]
            if first < 0x80 { return index + 2 }
            let count = Int(first & 0x7F)
            return index + 2 + count <= bytes.count ? index + 2 + count : nil
        }
        guard bytes.first == 0x30, let tbs = skipHeader(at: 0),
            tbs < bytes.count, bytes[tbs] == 0x30, let inner = skipHeader(at: tbs),
            inner < bytes.count
        else { return false }
        return bytes[inner] == 0x02
    }

    private static func run(_ arguments: [String]) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/openssl")
        process.arguments = arguments
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { throw HostError.network("local TLS identity generation failed") }
    }
}
