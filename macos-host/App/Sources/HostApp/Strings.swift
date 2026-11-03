import Foundation

/// Looks up a user-facing string in `Resources/en.lproj/Localizable.strings`.
///
/// `value` is the current English. It is the lookup's fallback, so a key that
/// is missing from the table — or a language with no translation yet — renders
/// exactly what shipped before the string moved out of code (plan 15 AX1).
///
/// The comment is empty on purpose: translations are made from the `.strings`
/// file itself, where each surface has its own section and its own notes.
func L(_ key: String, _ value: String) -> String {
    NSLocalizedString(key, tableName: nil, bundle: .main, value: value, comment: "")
}

/// `L` for a string that carries `String(format:)` arguments, so the specifiers
/// live in the resource file too:
///
///     LF("pairing.title", "Pair with %@?", peer)
///
/// Keep the argument order in step with the specifiers in the resource.
func LF(_ key: String, _ value: String, _ arguments: CVarArg...) -> String {
    String(format: L(key, value), arguments: arguments)
}
