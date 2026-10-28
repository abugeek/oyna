import Foundation
import XCTest

@testable import OrchardStreamCore

// The checked-in OPV1 corpus is the cross-language contract
// (`docs/design/opv1-wire.md` section 6). Load it from the repository instead
// of copying it into the package, so Rust, Swift, and Kotlin cannot drift.

enum OPV1VectorError: Error {
    case missingCorpus(String)
    case invalidJSON(String)
    case invalidHex(String)
    case missingField(String)
}

struct OPV1Vector {
    struct Expected {
        let typeName: String
        let typeID: UInt8
        let flags: UInt8
        let reserved: UInt16
        let sequence: UInt32
        let payloadLength: Int
        let payload: Data
        let consumed: Int
    }

    let name: String
    let description: String
    let version: Int
    let hex: String
    let bytes: Data
    let expected: Expected?
    let errorCode: String?
    let u64Fields: [String: UInt64]
}

enum OPV1VectorCorpus {
    // The corpus is the source of truth; the number of entries is not asserted
    // here, so adding a vector does not break this test (WS-13a changed 44 to 45).

    static func named(_ name: String) throws -> OPV1Vector {
        guard let vector = try load().first(where: { $0.name == name }) else {
            throw OPV1VectorError.missingField(name)
        }
        return vector
    }

    static func frame(named name: String) throws -> OPV1Frame {
        try OPV1Frame.decode(try named(name).bytes)
    }

    static func load() throws -> [OPV1Vector] {
        let root = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()  // OrchardStreamCoreTests
            .deletingLastPathComponent()  // Tests
            .deletingLastPathComponent()  // apple-client-core
            .deletingLastPathComponent()  // repository root
        let url = root.appendingPathComponent("tests/conformance/opv1-vectors.json")
        guard let data = try? Data(contentsOf: url) else {
            throw OPV1VectorError.missingCorpus(url.path)
        }
        guard let entries = try JSONSerialization.jsonObject(with: data) as? [[String: Any]] else {
            throw OPV1VectorError.invalidJSON(url.path)
        }
        return try entries.map(vector(from:))
    }

    private static func vector(from entry: [String: Any]) throws -> OPV1Vector {
        let name = try string(entry, "name")
        let hex = try string(entry, "hex")
        let decoded = entry["decoded"] as? [String: Any]
        let expected = try decoded.map { decoded -> OPV1Vector.Expected in
            OPV1Vector.Expected(
                typeName: try string(decoded, "type"),
                typeID: try uint8(decoded, "type_id"),
                flags: try uint8(decoded, "flags"),
                reserved: try uint16(decoded, "reserved"),
                sequence: try uint32(decoded, "sequence"),
                payloadLength: try integer(decoded, "payload_len"),
                payload: try hexData(string(decoded, "payload_hex")),
                consumed: try integer(decoded, "consumed"))
        }
        var fields: [String: UInt64] = [:]
        if let raw = decoded?["u64_fields"] as? [String: Any] {
            for (key, value) in raw {
                guard let text = value as? String, let parsed = UInt64(text) else {
                    throw OPV1VectorError.missingField("\(name).u64_fields.\(key)")
                }
                fields[key] = parsed
            }
        }
        return OPV1Vector(
            name: name,
            description: try string(entry, "description"),
            version: try integer(entry, "version"),
            hex: hex,
            bytes: try hexData(hex),
            expected: expected,
            errorCode: entry["error"] as? String,
            u64Fields: fields)
    }

    private static func string(_ object: [String: Any], _ key: String) throws -> String {
        guard let value = object[key] as? String else {
            throw OPV1VectorError.missingField(key)
        }
        return value
    }

    private static func integer(_ object: [String: Any], _ key: String) throws -> Int {
        if let number = object[key] as? NSNumber { return number.intValue }
        if let text = object[key] as? String, let value = Int(text) { return value }
        throw OPV1VectorError.missingField(key)
    }

    private static func uint8(_ object: [String: Any], _ key: String) throws -> UInt8 {
        let value = try integer(object, key)
        guard let converted = UInt8(exactly: value) else {
            throw OPV1VectorError.missingField(key)
        }
        return converted
    }

    private static func uint16(_ object: [String: Any], _ key: String) throws -> UInt16 {
        let value = try integer(object, key)
        guard let converted = UInt16(exactly: value) else {
            throw OPV1VectorError.missingField(key)
        }
        return converted
    }

    private static func uint32(_ object: [String: Any], _ key: String) throws -> UInt32 {
        let value = try integer(object, key)
        guard let converted = UInt32(exactly: value) else {
            throw OPV1VectorError.missingField(key)
        }
        return converted
    }

    private static func hexData(_ hex: String) throws -> Data {
        guard hex.count.isMultiple(of: 2) else { throw OPV1VectorError.invalidHex(hex) }
        var output = Data(capacity: hex.count / 2)
        var index = hex.startIndex
        while index < hex.endIndex {
            let next = hex.index(index, offsetBy: 2)
            guard let byte = UInt8(hex[index..<next], radix: 16) else {
                throw OPV1VectorError.invalidHex(hex)
            }
            output.append(byte)
            index = next
        }
        return output
    }
}

final class OPV1ConformanceTests: XCTestCase {
    func testCorpusEntriesAreUniqueAndWellFormed() throws {
        let vectors = try OPV1VectorCorpus.load()
        XCTAssertFalse(vectors.isEmpty)
        XCTAssertEqual(Set(vectors.map(\.name)).count, vectors.count)
        for vector in vectors {
            XCTAssertEqual(vector.version, 1, vector.name)
            XCTAssertFalse(vector.description.isEmpty, vector.name)
            XCTAssertNotEqual(vector.expected == nil, vector.errorCode == nil, vector.name)
            XCTAssertEqual(vector.bytes.count * 2, vector.hex.count, vector.name)
        }
    }

    func testEveryVectorMatchesItsExpectedResult() throws {
        let vectors = try OPV1VectorCorpus.load()
        for vector in vectors {
            if let code = vector.errorCode {
                do {
                    _ = try OPV1Frame.decode(vector.bytes)
                    XCTFail("\(vector.name): expected \(code), decoded successfully")
                } catch let error as OPV1Error {
                    XCTAssertEqual(error.code, code, vector.name)
                } catch {
                    XCTFail("\(vector.name): unexpected error \(error)")
                }
                continue
            }
            let expected = try XCTUnwrap(vector.expected, vector.name)
            let frame: OPV1Frame
            do {
                frame = try OPV1Frame.decode(vector.bytes)
            } catch {
                XCTFail("\(vector.name): \(error)")
                continue
            }
            XCTAssertEqual(frame.header.type.name, expected.typeName, "\(vector.name) type")
            XCTAssertEqual(frame.header.type.wireID, expected.typeID, "\(vector.name) type_id")
            XCTAssertEqual(frame.header.kind, expected.typeID, "\(vector.name) kind")
            XCTAssertEqual(frame.header.flags, expected.flags, "\(vector.name) flags")
            XCTAssertEqual(frame.header.reserved, expected.reserved, "\(vector.name) reserved")
            XCTAssertEqual(frame.header.sequence, expected.sequence, "\(vector.name) sequence")
            XCTAssertEqual(
                Int(frame.header.payloadLength), expected.payloadLength,
                "\(vector.name) payload_len")
            XCTAssertEqual(frame.payload, expected.payload, "\(vector.name) payload bytes")
            XCTAssertEqual(frame.payload.count, expected.payloadLength, vector.name)
            XCTAssertEqual(frame.consumed, expected.consumed, "\(vector.name) consumed")
            XCTAssertEqual(frame.consumed, OPV1Header.size + expected.payloadLength, vector.name)

            // Trailing bytes belong to the next read, so the round trip is over
            // the consumed prefix; for a clean frame that prefix is the input.
            let prefix = Data(vector.bytes.prefix(expected.consumed))
            XCTAssertEqual(try frame.encoded(), prefix, "\(vector.name) round trip")

            if expected.consumed == vector.bytes.count {
                XCTAssertNoThrow(try OPV1Frame.decodeExact(vector.bytes), vector.name)
            } else {
                XCTAssertThrowsError(try OPV1Frame.decodeExact(vector.bytes), vector.name) { error in
                    XCTAssertEqual((error as? OPV1Error)?.code, "payload_length_mismatch", vector.name)
                }
            }
        }
    }

    func testTimingWithStagesCarriesPerFrameStagesAndTheWindow() throws {
        let frame = try OPV1VectorCorpus.frame(named: "timing_with_stages")
        let timing = try XCTUnwrap(TimingPayload(payload: frame.payload))
        XCTAssertEqual(timing.framePTSMicroseconds, 1_000)
        XCTAssertEqual(
            timing.stages,
            TimingStages(
                captureMicroseconds: 900, encodeMicroseconds: 3_500, sendMicroseconds: 120))
        let window = try XCTUnwrap(timing.window)
        XCTAssertEqual(window.capture, TimingPercentiles(p50: 1_000, p95: 1_100, p99: 1_200))
        XCTAssertEqual(window.encode, TimingPercentiles(p50: 4_000, p95: 4_300, p99: 4_400))
        XCTAssertEqual(window.send, TimingPercentiles(p50: 200, p95: 220, p99: 240))
        XCTAssertEqual(window.samples, 58)
        XCTAssertEqual(timing.encoded, frame.payload)

        let legacy = try OPV1VectorCorpus.frame(named: "timing")
        let legacyTiming = try XCTUnwrap(TimingPayload(payload: legacy.payload))
        XCTAssertNil(legacyTiming.stages)
        XCTAssertNil(legacyTiming.window)
    }

    func testU64FieldsAreDecimalStringsAndDecodeExactly() throws {
        // Offsets of the u64 fields named by the corpus, relative to the payload.
        let offsets: [String: Int] = [
            "pts_us": 0,
            "client_send_us": 0,
            "host_recv_us": 8,
            "host_send_us": 16,
            "capture_host_us": 4,
            "send_host_us": 12,
        ]
        var checked = 0
        for vector in try OPV1VectorCorpus.load() where !vector.u64Fields.isEmpty {
            let frame = try OPV1Frame.decode(vector.bytes)
            for (field, expected) in vector.u64Fields {
                let offset = try XCTUnwrap(offsets[field], "\(vector.name): no offset for \(field)")
                let value: UInt64? = frame.payload.unsignedBE(offset)
                XCTAssertEqual(value, expected, "\(vector.name) \(field)")
                checked += 1
            }
        }
        XCTAssertGreaterThan(checked, 0)
    }
}
