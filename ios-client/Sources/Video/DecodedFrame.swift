import CoreVideo

struct DecodedFrame: Sendable {
    let image: DecodedImage
    let ptsMicroseconds: UInt64
    let count: Int
}
