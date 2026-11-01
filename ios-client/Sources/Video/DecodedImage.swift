import CoreVideo

/// VideoToolbox's callback lends a CVPixelBuffer without a `sending` annotation.
/// Retaining it prevents the decoder pool from reusing its storage. Neither the
/// decoder nor presenter writes pixels after this handoff; only the actor-owned
/// decoder calls VideoToolbox. Remove this adapter when the callback can transfer
/// directly into CVReadOnlyPixelBuffer under Swift's ownership checking.
struct DecodedImage: @unchecked Sendable {
    let buffer: CVPixelBuffer
}
