# WS-01 — CI, Repo Tooling & Scripts

**Branch:** `quality/ws01-ci-tooling` · **Wave:** 1 · **Merge first** (other PRs run under its gates)

## Goal

Make CI the thing that holds the quality bar: supply-chain-safe workflows, dependency
policy, secret scanning, cross-language linters for files nobody else owns, and fixes
to the helper scripts. Add **no new gates that fail on today's code**. A check that
needs another workstream's fix starts as `continue-on-error: true`, with a TODO naming
that workstream. WS-11 flips it to blocking.

## Owns

`.github/**`, `deny.toml`, `clippy.toml` (new), `.editorconfig` (new), `lefthook.yml` (new),
`.gitleaks.toml` (new), `ruff.toml` (new), `PSScriptAnalyzerSettings.psd1` (new),
`.git-blame-ignore-revs` (new), `scripts/**` **except** `scripts/check-ipc.mjs` (WS-08).

## Must not edit

`[workspace.lints]` in `Cargo.toml` (WS-11). Language configs owned elsewhere:
`ui/eslint.config.js` and `ui/tsconfig.json` (WS-08), `.swiftlint.yml` (WS-09),
`android-client/detekt.yml` (WS-10), `.clang-tidy` (WS-07).

## Findings

CI-01, SCRIPT-02, TOOL-01, TOOL-03 (repo-wide part).

## Steps

### 1. Harden the existing workflows (`ci.yml`, `macos-host.yml`, `release.yml`)
- Add a top-level `permissions: contents: read`. Grant more per job only where needed:
  `release.yml` needs `contents: write` for the release job only.
- Pin every `uses:` to a full 40-character commit SHA, with the tag in a comment:
  `uses: actions/checkout@<sha> # v4.x.y`. Resolve SHAs with
  `gh api repos/<owner>/<repo>/git/ref/tags/<tag>`. Don't copy SHAs from the audit.
- Add `.github/dependabot.yml` for `github-actions`, `cargo`, `npm` (root and `ui/`)
  and `gradle` (`android-client/`), weekly, grouped. This keeps the pinned SHAs current.
- Add a Rust cache (`Swatinem/rust-cache`, pinned) to Rust jobs.
- `release.yml`: change `npm install` to `npm ci`.
- Add `concurrency: { group: ${{ github.workflow }}-${{ github.ref }}, cancel-in-progress: true }`
  to CI (not to release).
- Add `quality/**` to the branch filters, so PRs into `quality/base` run CI.

### 2. New jobs in `ci.yml`
| Job | Runs on | Blocking at merge? |
| :--- | :--- | :--- |
| `cargo-deny` (`cargo deny check`) | ubuntu | yes (fix `deny.toml` until it passes today) |
| `cargo-machete` (unused deps) | ubuntu | no → WS-11 |
| `cargo-nextest` replaces `cargo test` (keep the doc tests: `cargo test --doc`) | windows | yes |
| `fuzz-smoke`: `cargo +nightly fuzz run <t> -- -max_total_time=60` for each target | ubuntu | no until WS-02 and WS-04 merge |
| `swift-test` (`swift test` in `apple-client-core`) | macos | yes if it passes today, otherwise no |
| `android` (`./gradlew test lint`) | ubuntu, with a JDK | yes if it passes today |
| `scripts-lint`: ruff, shellcheck, PSScriptAnalyzer | ubuntu / windows | yes after step 5 |
| `gitleaks` | ubuntu | yes (triage findings first) |
| `codeql` (new workflow file `codeql.yml`; languages: `javascript-typescript`, `actions`, `c-cpp` if a build is feasible, `swift` and `java-kotlin` later) | matrix | no (report only) |

Check that each tool supports what you need (for example, CodeQL's Rust support status
in late 2026) with the tool's current docs. Don't assume.

### 3. `deny.toml`
- Update to the schema of the cargo-deny version you pin. Check with `cargo deny --version`
  and read the changelog for config migrations.
- `[bans]`: **enforce the layering rule mechanically**:

  ```toml
  [[bans.deny]]
  name = "tauri"
  wrappers = ["orchardpane-tauri"]   # only the app shell may depend on tauri
  ```

  Verify the field names against the docs of your pinned cargo-deny version.
- `[licenses]`: allow the licenses actually present (`cargo deny list`). Don't copy the
  audit's list blindly. Add exceptions for `third_party/nvenc` if needed.
- `[sources]`: crates.io only. List any git dependency explicitly.
- `[advisories]`: `yanked = "deny"`. Any `ignore` entry needs a reason and a review date.

### 4. `clippy.toml`
Start small. These settings don't create new violations, because lint *levels* stay in
`Cargo.toml` (WS-11):

```toml
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-panic-in-tests = true
allow-dbg-in-tests = true
# Grows in WS-11 once violations are fixed:
disallowed-methods = []
```

Leave `msrv` to WS-11, since it couples to the edition decision.

### 5. Scripts (SCRIPT-02) and script linters
- `scripts/smoke-wgc-restart.ps1`: treat a zero-byte `recv` as EOF, and exit the loop with
  an error.
- `scripts/prepare-win-host.js`: honor `CARGO_TARGET_DIR` and `CARGO_BUILD_TARGET` when
  locating the built host binary. Fail with a clear message if it's missing.
- `scripts/mock-opv1-host.py` and other Python: use `with open(...)` or
  `Path.read_bytes()`. Add type hints where cheap.
- `ruff.toml`: `target-version` matching the Python you run, `select = ["E","F","W","I","B","UP","SIM","RUF"]`.
  Run `ruff check --fix` and `ruff format` on `scripts/*.py` only.
- `PSScriptAnalyzerSettings.psd1`: default rules, excluding `PSAvoidUsingWriteHost` (these
  are interactive scripts). Fix the real warnings.
- `shellcheck` all `*.sh`. Fix or annotate with `# shellcheck disable=SCxxxx  # reason`.

### 6. Repo-wide hygiene files
- `.editorconfig`: `root = true`, utf-8, final newline, trim trailing whitespace (except
  `*.md`), 4 spaces for rs/swift/kt/cpp/py, 2 for ts/tsx/json/yml. Keep line endings
  out of it, since `.gitattributes` handles those. Check whether `.gitattributes` exists
  and covers `*.sh` (LF) and `*.ps1`.
- `.gitleaks.toml`: extend the default rules. Allowlist test fixtures that contain fake
  keys, by path.
- `lefthook.yml`: fast pre-commit only (`cargo fmt --check` on staged Rust, eslint on
  staged UI files, ruff on staged Python, gitleaks `protect --staged`). Put nothing slow
  in pre-commit. Document `npx lefthook install` in the PR.
- `.git-blame-ignore-revs`: create it empty with a header comment. WS-14 appends the
  formatter commits.

### 7. SBOM (release only)
Add an SBOM step to `release.yml` (for example `syft` or `cargo cyclonedx`, pinned) and
attach the SBOM to the release.

## Verify

- `actionlint` passes on all workflows. Run it locally, or as a job.
- `cargo deny check` passes.
- Push the branch and confirm every **blocking** job is green on the PR.
  Non-blocking jobs may be red; list them in the PR.
- `ruff check scripts`, `shellcheck scripts/*.sh` and PSScriptAnalyzer on `scripts/*.ps1` are clean.

## Done when

- All actions are SHA-pinned, `permissions:` is least-privilege, and Dependabot is configured.
- The layering ban is in `deny.toml` and proven. Temporarily add `tauri` to a domain
  crate locally, and `cargo deny check bans` must fail.
- New jobs exist, with their blocking status documented in the PR.

## Tips

- Don't try to make CodeQL or clang-tidy blocking here. Report-only first.
- If `swift test` fails on `quality/base` today, add the job as non-blocking and tell
  WS-09 in "Cross-workstream requests".
