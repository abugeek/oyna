fn main() {
    #[cfg(target_os = "macos")]
    {
        // The native video surface is a thin AppKit/AVFoundation layer with a C
        // ABI. It is compiled per-target so the Rust transport can hand it
        // complete HEVC access units without a Swift runtime dependency.
        cc::Build::new()
            .file("native-video/OynaNativeVideo.mm")
            .flag("-fobjc-arc")
            .flag("-std=c++17")
            .flag("-Wno-unused-parameter")
            .compile("oyna_native_video");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
        println!("cargo:rustc-link-lib=framework=VideoToolbox");
        println!("cargo:rustc-link-lib=framework=QuartzCore");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=c++");
        println!("cargo:rerun-if-changed=native-video/OynaNativeVideo.mm");
    }
    // The Windows presenter's C++ lives in `crates/win-presenter`; the crate is
    // a `cfg(windows)` dependency of this one, so its build script links the
    // same object file the Tauri adapter has always used.
    tauri_build::build();
}
