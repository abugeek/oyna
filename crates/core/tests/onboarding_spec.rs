#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct OnboardingSpec {
    version: u32,
    steps: Vec<OnboardingStep>,
    whats_new: Vec<WhatsNewEntry>,
}

#[derive(Debug, Deserialize)]
struct OnboardingStep {
    id: String,
    platforms: Vec<String>,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    per_platform: bool,
    #[serde(default)]
    skippable: bool,
}

#[derive(Debug, Deserialize)]
struct WhatsNewEntry {
    id: String,
    min_version: String,
}

#[test]
fn onboarding_steps_spec_is_valid() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/onboarding/steps.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let spec: OnboardingSpec = serde_json::from_str(&raw).expect("steps.json should parse cleanly");

    assert_eq!(spec.version, 1);

    let expected_ids = ["welcome", "name", "role", "permissions", "pair_first"];
    let actual_ids: Vec<&str> = spec.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(actual_ids, expected_ids);

    let allowed_platforms: HashSet<&str> =
        HashSet::from(["*", "windows", "macos", "linux", "android", "ios"]);
    for step in &spec.steps {
        assert!(
            !step.platforms.is_empty(),
            "step {} must list at least one platform",
            step.id
        );
        for platform in &step.platforms {
            assert!(
                allowed_platforms.contains(platform.as_str()),
                "step {} has unknown platform {platform}",
                step.id
            );
        }
    }

    let name_step = spec.steps.iter().find(|s| s.id == "name").unwrap();
    assert!(name_step.required);
    assert_eq!(name_step.platforms, vec!["*"]);

    let role_step = spec.steps.iter().find(|s| s.id == "role").unwrap();
    assert_eq!(
        role_step.platforms,
        vec!["windows", "macos", "linux", "android"]
    );

    let perm_step = spec.steps.iter().find(|s| s.id == "permissions").unwrap();
    assert!(perm_step.per_platform);

    let pair_step = spec.steps.iter().find(|s| s.id == "pair_first").unwrap();
    assert!(pair_step.skippable);

    assert!(
        spec.whats_new
            .iter()
            .any(|entry| entry.id == "drop" && !entry.min_version.is_empty())
    );
}

#[test]
fn every_step_has_localized_strings_in_all_four_apps() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let raw = std::fs::read_to_string(root.join("docs/onboarding/steps.json")).unwrap();
    let spec: OnboardingSpec = serde_json::from_str(&raw).unwrap();

    let langs = ["en", "uz", "ru", "es"];
    let windows_tables: Vec<(&str, String)> = langs
        .iter()
        .map(|lang| {
            let path = root.join(format!(
                "windows-app/Oyna.WinUI/Strings/{lang}/Resources.resw"
            ));
            (
                *lang,
                std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
            )
        })
        .collect();
    let macos_tables: Vec<(&str, String)> = langs
        .iter()
        .map(|lang| {
            let path = root.join(format!(
                "macos-host/App/Resources/{lang}.lproj/Localizable.strings"
            ));
            (
                *lang,
                std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
            )
        })
        .collect();
    let ios_tables: Vec<(&str, String)> = langs
        .iter()
        .map(|lang| {
            let path = root.join(format!(
                "ios-client/Sources/Resources/{lang}.lproj/Localizable.strings"
            ));
            (
                *lang,
                std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
            )
        })
        .collect();
    let android_tables: Vec<(&str, String)> = [
        ("en", "values"),
        ("uz", "values-uz"),
        ("ru", "values-ru"),
        ("es", "values-es"),
    ]
    .iter()
    .map(|(lang, dir)| {
        let path = root.join(format!("android-client/app/src/main/res/{dir}/strings.xml"));
        (
            *lang,
            std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
        )
    })
    .collect();

    for step in &spec.steps {
        let win_key = format!("name=\"onboarding.step.{}.title\"", step.id);
        for (lang, content) in &windows_tables {
            assert!(
                content.contains(&win_key),
                "Windows {lang} Resources.resw missing {win_key}"
            );
        }

        let mac_key = format!("\"onboarding.step.{}\"", step.id);
        for (lang, content) in &macos_tables {
            assert!(
                content.contains(&mac_key),
                "macOS {lang} Localizable.strings missing {mac_key}"
            );
        }

        let ios_key = format!("\"{}\" =", step.id);
        for (lang, content) in &ios_tables {
            assert!(
                content.contains(&ios_key),
                "iOS {lang} Localizable.strings missing {ios_key}"
            );
        }

        let android_key = format!("name=\"onboarding_{}_title\"", step.id);
        for (lang, content) in &android_tables {
            assert!(
                content.contains(&android_key),
                "Android {lang} strings.xml missing {android_key}"
            );
        }
    }
}

/// iOS bundles its own copy of the spec, so it can drift from the shared one.
#[test]
fn ios_copy_of_the_steps_matches() {
    let read = |path: &str| -> serde_json::Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    assert_eq!(
        read("../../ios-client/Sources/Resources/steps.json"),
        read("../../docs/onboarding/steps.json")
    );
}
