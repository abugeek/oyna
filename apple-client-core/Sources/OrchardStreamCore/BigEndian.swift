import Foundation

extension Data {
    public func unsignedBE<T: FixedWidthInteger & UnsignedInteger>(_ offset: Int, as: T.Type = T.self) -> T? {
        let size = MemoryLayout<T>.size
        guard offset >= 0, offset <= count, size <= count - offset else { return nil }
        return self[(startIndex + offset)..<(startIndex + offset + size)].reduce(T.zero) {
            ($0 << 8) | T($1)
        }
    }

    public func floatBE(_ offset: Int) -> Float? {
        guard let bits: UInt32 = unsignedBE(offset) else { return nil }
        let value = Float(bitPattern: bits)
        return value.isFinite ? value : nil
    }

    public mutating func appendBE<T: FixedWidthInteger>(_ value: T) {
        var bigEndian = value.bigEndian
        Swift.withUnsafeBytes(of: &bigEndian) { append(contentsOf: $0) }
    }
}
