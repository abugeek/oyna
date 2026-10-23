import Foundation

public enum AnnexB {
    /// Accept both 3- and 4-byte delimiters. End a NAL at the next delimiter's
    /// beginning, not its payload start (the original spike included that delimiter).
    public static func split(_ data: Data) -> [Data] {
        let bytes = [UInt8](data)
        var units: [Data] = []
        var start: Int?
        var index = 0
        while index + 3 <= bytes.count {
            let length: Int
            if index + 4 <= bytes.count, bytes[index...index + 3].elementsEqual([0, 0, 0, 1]) {
                length = 4
            } else if bytes[index...index + 2].elementsEqual([0, 0, 1]) {
                length = 3
            } else {
                index += 1
                continue
            }
            if let start { append(bytes, start: start, end: index, to: &units) }
            start = index + length
            index += length
        }
        if let start { append(bytes, start: start, end: bytes.count, to: &units) }
        return units
    }

    public static func lengthPrefixed(_ units: [Data], codec: VideoCodec) -> Data {
        var output = Data()
        for unit in units {
            guard let byte = unit.first, !codec.parameterSetTypes.contains(codec.nalType(byte)) else { continue }
            output.appendBE(UInt32(unit.count))
            output.append(unit)
        }
        return output
    }

    private static func append(_ bytes: [UInt8], start: Int, end: Int, to units: inout [Data]) {
        var end = end
        while end > start, bytes[end - 1] == 0 { end -= 1 }
        if end > start { units.append(Data(bytes[start..<end])) }
    }
}
