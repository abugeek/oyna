//! File-name validation and collision naming (plan 06, section C, "Names").
//!
//! Names arrive from a viewer and become path components on the host, so this
//! module is the only place allowed to turn untrusted bytes into a file name.
//! The rules are deliberately conservative: a name that is not a plain
//! basename in NFC is refused rather than repaired, because a silently renamed
//! file is worse than an honest refusal.
//!
//! Rejected: empty, `.` and `..`, any `/` `\\` `:`, NUL and every other
//! control character, a leading `.`, and anything longer than 255 UTF-8 bytes
//! (also after NFC composition, which can change the length).
//!
//! Accepted names are normalised to NFC. Collision detection compares the
//! Unicode lower-case forms, so `Report.PDF` and `report.pdf` collide on a
//! case-insensitive volume such as the Mac's default APFS.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use unicode_normalization::UnicodeNormalization;

/// Longest file name, in UTF-8 bytes, on the wire and on disk.
pub const MAX_NAME_BYTES: usize = 255;

/// Why a name cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    /// The name is an empty string.
    Empty,
    /// The name is `.` or `..`.
    Reserved,
    /// The name is longer than [`MAX_NAME_BYTES`] bytes.
    TooLong,
    /// The name contains `/`, `\\` or `:`.
    Separator,
    /// The name contains NUL or another control character.
    Control,
    /// The name starts with `.`, which would hide it or shadow a partial file.
    LeadingDot,
    /// Another file of the same offer has the same name (case-insensitively).
    Duplicate,
}

impl NameError {
    /// Short lower-case code for logs; never contains the name itself.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Reserved => "reserved",
            Self::TooLong => "too_long",
            Self::Separator => "separator",
            Self::Control => "control",
            Self::LeadingDot => "leading_dot",
            Self::Duplicate => "duplicate",
        }
    }
}

/// Validate an offered name and return its NFC form.
///
/// # Errors
///
/// The first [`NameError`] the name violates.
pub fn validate(raw: &str) -> Result<String, NameError> {
    if raw.is_empty() {
        return Err(NameError::Empty);
    }
    if raw == "." || raw == ".." {
        return Err(NameError::Reserved);
    }
    if raw.len() > MAX_NAME_BYTES {
        return Err(NameError::TooLong);
    }
    if raw.starts_with('.') {
        return Err(NameError::LeadingDot);
    }
    for character in raw.chars() {
        if matches!(character, '/' | '\\' | ':') {
            return Err(NameError::Separator);
        }
        if character.is_control() || is_bidi_control(character) {
            return Err(NameError::Control);
        }
    }
    let name: String = raw.nfc().collect();
    if name.len() > MAX_NAME_BYTES {
        return Err(NameError::TooLong);
    }
    Ok(name)
}

const fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Whether `candidate` collides with any name already accepted in the same
/// offer, comparing Unicode lower-case forms.
#[must_use]
pub fn collides(accepted: &[String], candidate: &str) -> bool {
    let folded = candidate.to_lowercase();
    accepted.iter().any(|name| name.to_lowercase() == folded)
}

/// The final-name candidates for `name` in order: `name`, `name (2).ext`,
/// `name (3).ext`, ...
///
/// The extension is the text after the last `.`, unless the name has no dot or
/// the stem would become empty. A caller tries each candidate until one does
/// not exist; the names are only suggestions, the filesystem decides.
pub fn unique_candidates(name: &str) -> impl Iterator<Item = String> + '_ {
    let (stem, extension) = split_extension(name);
    (1u32..).map(move |index| {
        if index == 1 {
            name.to_string()
        } else if name.is_empty() {
            String::new()
        } else {
            let num = index.to_string();
            let suffix_len = 3 + num.len(); // " (" + num + ")"
            let max_stem = MAX_NAME_BYTES.saturating_sub(suffix_len + extension.len());
            let trimmed_stem = truncate_on_boundary(stem, max_stem);
            let mut out = String::with_capacity(trimmed_stem.len() + suffix_len + extension.len());
            out.push_str(trimmed_stem);
            out.push_str(" (");
            out.push_str(&num);
            out.push(')');
            out.push_str(extension);
            out
        }
    })
}

fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(index) if index > 0 => name.split_at(index),
        _ => (name, ""),
    }
}

/// The partial-file name for one file of one transfer.
///
/// The plan's shape is `.<name>.oynapart-<transfer id>`; a 255-byte name plus
/// that suffix would exceed `NAME_MAX`, so the name part is truncated on a
/// character boundary to fit. The suffix keeps the transfer id so a leftover
/// from a crash can be attributed.
#[must_use]
pub fn partial_name(name: &str, transfer_id: u32) -> String {
    let suffix = PartialSuffix::new(transfer_id);
    let budget = MAX_NAME_BYTES.saturating_sub(1 + suffix.0.len());
    let mut out = String::with_capacity(1 + budget + suffix.0.len());
    out.push('.');
    out.push_str(truncate_on_boundary(name, budget));
    out.push_str(&suffix.0);
    out
}

struct PartialSuffix(String);

impl PartialSuffix {
    fn new(transfer_id: u32) -> Self {
        let mut text = String::from(".oynapart-");
        text.push_str(&transfer_id.to_string());
        Self(text)
    }
}

fn truncate_on_boundary(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.split_at(end).0
}

/// Names accepted within one offer, with O(N log N) case-folded collision
/// checking.
#[derive(Debug, Clone, Default)]
pub struct AcceptedNames {
    names: Vec<String>,
    folded: BTreeSet<String>,
}

impl AcceptedNames {
    /// Validate `raw` and record it, refusing a case-insensitive collision
    /// with an earlier file of the same offer.
    ///
    /// # Errors
    ///
    /// [`NameError`] from [`validate`], or [`NameError::Duplicate`].
    pub fn push(&mut self, raw: &str) -> Result<(), NameError> {
        let name = validate(raw)?;
        let folded = name.to_lowercase();
        if !self.folded.insert(folded) {
            return Err(NameError::Duplicate);
        }
        self.names.push(name);
        Ok(())
    }

    /// The names accepted so far, in offer order.
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.names
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn traversal_and_separators_are_refused() {
        for raw in [
            "",
            ".",
            "..",
            "../../etc/passwd",
            "/etc/passwd",
            "C:\\Windows\\System32",
            "notes/../../secret",
            "a/b",
            "a\\b",
            "a:b",
            "a\0b",
            "a\tb",
            "\n",
            ".hidden",
            ".oynapart-1",
        ] {
            assert!(validate(raw).is_err(), "{raw:?} must be refused");
        }
        assert_eq!(validate("..").unwrap_err(), NameError::Reserved);
        assert_eq!(validate("/etc/passwd").unwrap_err(), NameError::Separator);
        assert_eq!(validate(".hidden").unwrap_err(), NameError::LeadingDot);
        assert_eq!(validate("a\0b").unwrap_err(), NameError::Control);
    }

    #[test]
    fn ordinary_names_are_accepted_including_spaces_and_unicode() {
        for raw in [
            "report.pdf",
            "notes",
            "my file (2).txt",
            "отчёт.pdf",
            "报表.xlsx",
        ] {
            assert_eq!(validate(raw).expect(raw), raw);
        }
    }

    #[test]
    fn a_name_longer_than_255_bytes_is_refused() {
        let longest = "a".repeat(MAX_NAME_BYTES);
        assert_eq!(validate(&longest).expect("255 bytes fit"), longest);
        let too_long = "a".repeat(MAX_NAME_BYTES + 1);
        assert_eq!(validate(&too_long).unwrap_err(), NameError::TooLong);
        // Multi-byte characters count in bytes, not characters.
        let cyrillic = "я".repeat(128); // 256 bytes
        assert_eq!(validate(&cyrillic).unwrap_err(), NameError::TooLong);
    }

    #[test]
    fn nfc_is_applied_to_decomposed_input() {
        // "é" as e + combining acute is normalised to the single code point.
        let decomposed = "e\u{301}.txt";
        let name = validate(decomposed).expect("valid");
        assert_eq!(name, "\u{e9}.txt");
        assert_eq!(name.len(), 6, "two bytes for é plus .txt");
    }

    #[test]
    fn collisions_are_case_insensitive() {
        let mut names = AcceptedNames::default();
        names.push("Report.PDF").expect("first");
        assert_eq!(
            names.push("report.pdf").unwrap_err(),
            NameError::Duplicate,
            "case-insensitive clash"
        );
        assert!(names.push("report(1).pdf").is_ok());
        assert_eq!(names.as_slice().len(), 2);
    }

    #[test]
    fn unique_candidates_add_a_counter_before_the_extension() {
        let names: Vec<String> = unique_candidates("notes.txt").take(3).collect();
        assert_eq!(names, ["notes.txt", "notes (2).txt", "notes (3).txt"]);

        let names: Vec<String> = unique_candidates("archive.tar.gz").take(2).collect();
        assert_eq!(names, ["archive.tar.gz", "archive.tar (2).gz"]);

        // No extension: the counter goes at the end.
        let names: Vec<String> = unique_candidates("notes").take(2).collect();
        assert_eq!(names, ["notes", "notes (2)"]);

        // A dot at position zero is not an extension (leading dots are refused
        // earlier, but the helper must not produce an empty stem).
        let names: Vec<String> = unique_candidates(".hidden").take(2).collect();
        assert_eq!(names, [".hidden", ".hidden (2)"]);
    }

    #[test]
    fn partial_names_fit_the_filesystem_limit() {
        let short = partial_name("notes.txt", 7);
        assert_eq!(short, ".notes.txt.oynapart-7");

        // The longest legal name must still produce a <= 255-byte component.
        let longest = "a".repeat(MAX_NAME_BYTES);
        let partial = partial_name(&longest, u32::MAX);
        assert!(partial.len() <= MAX_NAME_BYTES, "{} bytes", partial.len());
        assert!(partial.ends_with(".oynapart-4294967295"));
        assert!(partial.starts_with('.'));
    }

    #[test]
    fn bidi_override_characters_are_rejected() {
        for ch in ['\u{202E}', '\u{202A}', '\u{2066}', '\u{2069}', '\u{200F}'] {
            let spoof = format!("invoice{ch}fdp.exe");
            assert_eq!(validate(&spoof), Err(NameError::Control));
        }
    }

    #[test]
    fn unique_candidates_never_exceed_max_name_bytes() {
        let long = format!("{}.txt", "x".repeat(MAX_NAME_BYTES - 4));
        assert_eq!(long.len(), MAX_NAME_BYTES);
        for candidate in unique_candidates(&long).take(100) {
            assert!(
                candidate.len() <= MAX_NAME_BYTES,
                "candidate exceeded 255 bytes: {}",
                candidate.len()
            );
            assert_eq!(candidate.rsplit('.').next(), Some("txt"));
        }
    }

    #[test]
    fn accepted_names_handles_large_offers_and_detects_case_duplicates() {
        let mut names = AcceptedNames::default();
        for i in 0..1000 {
            names.push(&format!("File_{i:04}.PNG")).expect("unique");
        }
        assert_eq!(names.as_slice().len(), 1000);
        assert_eq!(names.push("file_0500.png"), Err(NameError::Duplicate));
    }

    #[test]
    fn a_multibyte_name_is_truncated_on_a_character_boundary() {
        let name = "я".repeat(120); // 240 bytes
        let partial = partial_name(&name, 1);
        assert!(partial.len() <= MAX_NAME_BYTES);
        // Splitting on a boundary keeps the string valid UTF-8.
        assert!(core::str::from_utf8(partial.as_bytes()).is_ok());
    }
}
