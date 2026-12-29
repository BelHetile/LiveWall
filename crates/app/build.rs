fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/platform/default_screen.m");
    cc::Build::new()
        .file("src/platform/default_screen.m")
        .flag("-fobjc-arc")
        .flag("-fno-modules")
        .flag("-Wall")
        .flag("-Wextra")
        .warnings_into_errors(true)
        .compile("livewall_default_screen");
    for framework in ["Foundation", "AppKit", "CoreGraphics", "ColorSync", "Security", "ImageIO"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
