import CoreVideo
import OynaRender

struct DecodedFrame: Sendable {
    let image: DecodedImage
    let ptsMicroseconds: UInt64
    let count: Int
    /// The YUV→RGB matrix the stream declares, so the presenter's shader uses
    /// the right one (plan 09-M3).
    let matrix: ColourMatrix
    let startup: FirstFrameTrace?
}
