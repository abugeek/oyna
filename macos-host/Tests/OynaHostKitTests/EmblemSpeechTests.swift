import OynaStreamCore
import XCTest
@testable import OynaHostKit

/// The spoken tables must match `docs/design/emblem.md` exactly: a person
/// comparing two screens by ear is relying on these names being the same words
/// the other platform says.
final class EmblemSpeechTests: XCTestCase {
    func testDesignVectorReadsAsWords() {
        // docs/design/emblem-vectors.json: shapes [7,6,5,4], colors [3,5,7,1].
        let spoken = EmblemSpeech.spokenEmblem(shapes: [7, 6, 5, 4], colors: [3, 5, 7, 1])
        XCTAssertEqual(spoken, "plus, cyan; star, violet; hexagon, red; pentagon, yellow")
    }

    func testShapeAndColourTables() {
        XCTAssertEqual(EmblemSpeech.shapeNames,
                       ["circle", "square", "triangle", "diamond",
                        "pentagon", "hexagon", "star", "plus"])
        XCTAssertEqual(EmblemSpeech.colorNames,
                       ["orange", "yellow", "green", "cyan",
                        "blue", "violet", "pink", "red"])
    }

    func testDigitsAreReadOneAtATime() {
        XCTAssertEqual(EmblemSpeech.spokenDigits("064277"),
                       "zero six four two seven seven")
        // The host shows "064 277"; the space must not become a word.
        XCTAssertEqual(EmblemSpeech.spokenDigits("064 277"),
                       "zero six four two seven seven")
    }

    func testSentencePutsTheCodeFirst() {
        let confirmation = CoreConfirmation(digits: "064277",
                                            shapes: [7, 6, 5, 4],
                                            colors: [3, 5, 7, 1])
        let sentence = EmblemSpeech.sentence(for: confirmation)
        XCTAssertTrue(sentence.hasPrefix("Code: zero six four two seven seven."))
        XCTAssertTrue(sentence.contains("Emblem: plus, cyan; star, violet"))
    }

    func testShortOrUnknownSlotsStillSaySomething() {
        XCTAssertEqual(EmblemSpeech.spokenEmblem(shapes: [], colors: []),
                       "shape 1, colour 1; shape 2, colour 2; shape 3, colour 3; shape 4, colour 4")
        // The core masks to 3 bits, but a bad value must not trap.
        XCTAssertEqual(EmblemSpeech.shapeName(9), "square")
        XCTAssertEqual(EmblemSpeech.colorName(255), "red")
    }
}
