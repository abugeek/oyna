import Foundation
import OynaStreamCore

/// Everything the pairing screens say out loud.
///
/// Plan 15 (AX4) requires a person to be able to pair two devices *by ear*: the
/// six digits read one at a time and the four emblem slots named as
/// "plus, cyan" rather than described as shapes on a screen. The tables here are
/// the spoken half of `docs/design/emblem.md`; the visual half lives in
/// `CoreConfirmation.emblemGlyphs`.
public enum EmblemSpeech {
    /// Shape indices 0..7, in the order the design document lists them.
    public static let shapeNames = [
        "circle", "square", "triangle", "diamond",
        "pentagon", "hexagon", "star", "plus",
    ]

    /// Colour indices 0..7, in the order the design document lists them.
    public static let colorNames = [
        "orange", "yellow", "green", "cyan",
        "blue", "violet", "pink", "red",
    ]

    /// The four slots as words: "plus, cyan; star, violet; …".
    ///
    /// Unknown indices cannot happen with a well-formed core, but a spoken
    /// screen must still say something rather than crash, so they read as the
    /// slot number.
    public static func spokenEmblem(shapes: [UInt8], colors: [UInt8]) -> String {
        let slots = (0..<4).map { index -> String in
            let shape = index < shapes.count ? shapeName(shapes[index]) : "shape \(index + 1)"
            let color = index < colors.count ? colorName(colors[index]) : "colour \(index + 1)"
            return "\(shape), \(color)"
        }
        return slots.joined(separator: "; ")
    }

    /// Digits one at a time, so "064 277" is not read as "sixty-four thousand".
    public static func spokenDigits(_ digits: String) -> String {
        let words = digits.compactMap { character -> String? in
            guard let value = character.wholeNumberValue, (0...9).contains(value) else { return nil }
            return digitWords[value]
        }
        return words.joined(separator: " ")
    }

    public static func shapeName(_ index: UInt8) -> String {
        shapeNames[Int(index) % shapeNames.count]
    }

    public static func colorName(_ index: UInt8) -> String {
        colorNames[Int(index) % colorNames.count]
    }

    /// One line for a prompt's body text: digits first (they are the primary
    /// check), then the emblem.
    public static func sentence(for confirmation: CoreConfirmation) -> String {
        """
        Code: \(spokenDigits(confirmation.digits)).
        Emblem: \(spokenEmblem(shapes: confirmation.shapes, colors: confirmation.colors)).
        """
    }

    private static let digitWords = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    ]
}
