import Foundation

/// The four-slot emblem shared by the native screens.
///
/// The core derives `shape = seed[i] & 7` and `color = (seed[i] >> 3) & 7`.
/// Keep this table in step with docs/design/emblem.md and its test vector.
public enum EmblemRender {
    public static let glyphs = ["●", "■", "▲", "◆", "⬟", "⬢", "★", "✚"]
    public static let colors = [
        "#f97316", "#eab308", "#22c55e", "#06b6d4",
        "#3b82f6", "#a855f7", "#ec4899", "#ef4444",
    ]

    public static func slots(seed: Data) -> (shapes: [Int], colors: [Int]) {
        var shapes = [Int](repeating: 0, count: 4)
        var colors = [Int](repeating: 0, count: 4)
        for index in 0..<4 {
            let byte = index < seed.count ? Int(seed[index]) : 0
            shapes[index] = byte & 7
            colors[index] = (byte >> 3) & 7
        }
        return (shapes, colors)
    }
}
