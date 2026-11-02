//! Risky file types for the visitor prompt (plan 13 rule 7).
//!
//! A one-off visitor may send files after the person at the Mac approves each
//! transfer. The approval is only meaningful if it says what the file can do,
//! so every offered name is classified here and the prompt marks the risky
//! ones in the warning colour with [`WARNING`].
//!
//! The classifier is deliberately extension-based and conservative: it never
//! looks inside the file, and an unknown extension is not flagged. The Mac
//! still quarantines everything and never opens a received file, so a missed
//! label costs a warning, not execution.

/// The wording the prompt shows next to a risky file (plan 13 rule 7).
pub const WARNING: &str = "This file can run code";

/// Why a file is marked as risky.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskKind {
    /// A native program or app bundle.
    Executable,
    /// An interpreter or shell script, including Java archives.
    Script,
    /// A package, disk image or installer.
    Installer,
    /// An archive that can hide another file of any of these kinds.
    Archive,
    /// An Office document that may contain macros.
    MacroDocument,
    /// A Windows shortcut or URL that can point anywhere.
    Shortcut,
}

impl RiskKind {
    /// Short category label for the prompt, e.g. `"installer"`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Executable => "program",
            Self::Script => "script",
            Self::Installer => "installer",
            Self::Archive => "archive",
            Self::MacroDocument => "document with macros",
            Self::Shortcut => "shortcut",
        }
    }
}

impl core::fmt::Display for RiskKind {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.label())
    }
}

/// Classifies one offered file name.
///
/// The name is a validated basename (see [`super::names`]), so this only looks
/// at the final extension. Case-insensitive, ASCII only.
#[must_use]
pub fn classify(name: &str) -> Option<RiskKind> {
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() || extension.is_empty() {
        // `.bashrc` is a dotfile, not a script.
        return None;
    }
    if matches_any(
        extension,
        &["dmg", "pkg", "mpkg", "msi", "msix", "appx", "deb", "rpm"],
    ) {
        return Some(RiskKind::Installer);
    }
    if matches_any(extension, &["exe", "com", "scr", "app", "command", "cpl"]) {
        return Some(RiskKind::Executable);
    }
    if matches_any(
        extension,
        &[
            "sh",
            "bash",
            "zsh",
            "fish",
            "ps1",
            "psm1",
            "py",
            "pyw",
            "rb",
            "pl",
            "php",
            "js",
            "mjs",
            "cjs",
            "jar",
            "vbs",
            "vbe",
            "wsf",
            "wsh",
            "scpt",
            "applescript",
            "ahk",
            "bat",
            "cmd",
        ],
    ) {
        return Some(RiskKind::Script);
    }
    if matches_any(
        extension,
        &[
            "docm", "dotm", "xlsm", "xltm", "xlam", "pptm", "potm", "ppam",
        ],
    ) {
        return Some(RiskKind::MacroDocument);
    }
    if matches_any(
        extension,
        &[
            "zip", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "7z", "rar", "zst", "lz",
            "lzma", "iso", "cab",
        ],
    ) {
        return Some(RiskKind::Archive);
    }
    if matches_any(extension, &["lnk", "url", "webloc", "desktop"]) {
        return Some(RiskKind::Shortcut);
    }
    None
}

fn matches_any(extension: &str, candidates: &[&str]) -> bool {
    candidates
        .iter()
        .any(|candidate| extension.eq_ignore_ascii_case(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_classifier_table_matches_the_prompt_categories() {
        for (name, expected) in [
            ("setup.exe", Some(RiskKind::Executable)),
            ("Oyna.app", Some(RiskKind::Executable)),
            ("run.command", Some(RiskKind::Executable)),
            ("install.pkg", Some(RiskKind::Installer)),
            ("Oyna.dmg", Some(RiskKind::Installer)),
            ("update.msi", Some(RiskKind::Installer)),
            ("build.sh", Some(RiskKind::Script)),
            ("deploy.ps1", Some(RiskKind::Script)),
            ("tool.jar", Some(RiskKind::Script)),
            ("macro.docm", Some(RiskKind::MacroDocument)),
            ("budget.xlsm", Some(RiskKind::MacroDocument)),
            ("photos.zip", Some(RiskKind::Archive)),
            ("backup.tar.gz", Some(RiskKind::Archive)),
            ("bundle.7z", Some(RiskKind::Archive)),
            ("shortcut.lnk", Some(RiskKind::Shortcut)),
            ("site.url", Some(RiskKind::Shortcut)),
            ("notes.txt", None),
            ("photo.JPG", None),
            ("report.pdf", None),
            ("video.mp4", None),
            ("README", None),
            (".bashrc", None),
            ("evil.exe.txt", None),
        ] {
            assert_eq!(classify(name), expected, "{name}");
        }
    }

    #[test]
    fn the_warning_matches_the_plan_wording() {
        assert_eq!(WARNING, "This file can run code");
        assert_eq!(RiskKind::Installer.label(), "installer");
    }
}
