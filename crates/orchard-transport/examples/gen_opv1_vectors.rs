//! Regenerate `tests/conformance/opv1-vectors.json`.
//!
//! Run from the workspace root:
//! `cargo run -p orchardpane-transport --example gen_opv1_vectors`

#[path = "../tests/vectors/mod.rs"]
mod vectors;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/opv1-vectors.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, vectors::render())?;
    println!(
        "wrote {} ({} vectors)",
        path.display(),
        vectors::vectors().len()
    );
    Ok(())
}
