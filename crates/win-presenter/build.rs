fn main() {
    println!("cargo:rerun-if-changed=native/OynaNativeVideoWindows.cpp");

    #[cfg(target_os = "windows")]
    {
        // The presenter is a pure Win32/D3D11/Media Foundation translation
        // unit. Keeping it in its own crate lets both the Tauri adapter
        // (`src-tauri`) and the WinUI shell (through `oyna-win-ffi`) link the
        // same code and the same C ABI.
        cc::Build::new()
            .file("native/OynaNativeVideoWindows.cpp")
            .flag("/std:c++17")
            .flag("/EHsc")
            .flag("/utf-8")
            .compile("oyna_native_video_windows");
        for library in [
            "mfplat", "mf", "mfuuid", "d3d11", "d3d10", "dxgi", "ole32", "user32", "gdi32",
        ] {
            println!("cargo:rustc-link-lib={library}");
        }
    }
}
