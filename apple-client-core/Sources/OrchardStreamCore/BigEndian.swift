import Foundation

public extension Data {
    func unsignedBE<T: FixedWidthInteger & UnsignedInteger>(_ offset: Int, as: T.Type = T.self) -> T? {
        let size = MemoryLayout<T>.size
        guard offset >= 0, offset <= count, size <= count - offset else { return nil }
        return self[(startIndex + offset)..<(startIndex + offset + size)].reduce(T.zero) {
            ($0 << 8) | T($1)
        }
    }

    mutating func appendBE<T: FixedWidthInteger>(_ value: T) {
        var bigEndian = value.bigEndian
        Swift.withUnsafeBytes(of: &bigEndian) { append(contentsOf: $0) }
    }
}
