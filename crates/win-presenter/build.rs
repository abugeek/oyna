fn main() {
    println!("cargo:rerun-if-changed=native/OynaNativeVideoWindows.cpp");
    // The rig-capturable define changes the compiled surface, so a changed
    // value must rebuild the C++ (Cargo does not track env reads itself).
    println!("cargo:rerun-if-env-changed=OYNA_RIG_CAPTURABLE");

    #[cfg(target_os = "windows")]
    {
        // The presenter is a pure Win32/D3D11/Media Foundation translation
        // unit. Keeping it in its own crate lets both the Tauri adapter
        // (`src-tauri`) and the WinUI shell (through `oyna-win-ffi`) link the
        // same code and the same C ABI.
        let mut build = cc::Build::new();
        build
            .file("native/OynaNativeVideoWindows.cpp")
            .flag("/std:c++17")
            .flag("/EHsc")
            .flag("/utf-8");
        // A debug build only: lets the QA rig opt the overlay back into screen
        // capture so a screenshot can show the decoded frame. Release builds
        // always exclude the surface from capture.
        // Debug builds, or a release explicitly marked for the rig: the
        // measurement scripts screenshot the panel, and a surface excluded from
        // capture shows up as a still image.
        if std::env::var("PROFILE").as_deref() == Ok("debug")
            || std::env::var_os("OYNA_RIG_CAPTURABLE").is_some()
        {
            build.define("OYNA_RIG_CAPTURABLE", None);
        }
        build.compile("oyna_native_video_windows");
        for library in [
            "mfplat", "mf", "mfuuid", "d3d11", "d3d10", "dxgi", "ole32", "user32", "gdi32",
            // CODECAPI_AVLowLatencyMode's GUID lives here.
            "strmiids",
        ] {
            println!("cargo:rustc-link-lib={library}");
        }
    }
}
