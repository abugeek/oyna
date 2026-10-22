fn main() {
    #[cfg(target_os = "macos")]
    {
        // The native video surface is a thin AppKit/AVFoundation layer with a C
        // ABI. It is compiled per-target so the Rust transport can hand it
        // complete HEVC access units without a Swift runtime dependency.
        cc::Build::new()
            .file("native-video/OrchardNativeVideo.mm")
            .flag("-fobjc-arc")
            .flag("-std=c++17")
            .flag("-Wno-unused-parameter")
            .compile("orchard_native_video");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
        println!("cargo:rustc-link-lib=framework=VideoToolbox");
        println!("cargo:rustc-link-lib=framework=QuartzCore");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=c++");
        println!("cargo:rerun-if-changed=native-video/OrchardNativeVideo.mm");
    }
    #[cfg(target_os = "windows")]
    {
        // Windows presenter: D3D11 + DXGI flip swapchain + Media Foundation.
        cc::Build::new()
            .file("native-video-windows/OrchardNativeVideoWindows.cpp")
            .flag("/std:c++17")
            .flag("/EHsc")
            .flag("/utf-8")
            .compile("orchard_native_video_windows");
        for library in [
            "mfplat", "mf", "mfuuid", "d3d11", "d3d10", "dxgi", "ole32", "user32", "gdi32",
        ] {
            println!("cargo:rustc-link-lib={library}");
        }
        println!("cargo:rerun-if-changed=native-video-windows/OrchardNativeVideoWindows.cpp");
    }
    tauri_build::build();
}
