import Foundation
import Testing
@testable import OrchardStreamCore

struct EmblemTests {
    /// Keep in step with docs/design/emblem.md and the Rust/Kotlin tests.
    @Test func sharedEmblemVector() {
        let seed = Data([
            0x1f, 0x2e, 0x3d, 0x4c, 0x5b, 0x6a, 0x79, 0x88,
            0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6, 0x07, 0x18,
        ])
        let slots = EmblemRender.slots(seed: seed)
        #expect(slots.shapes == [7, 6, 5, 4])
        #expect(slots.colors == [3, 5, 7, 1])
    }
}
