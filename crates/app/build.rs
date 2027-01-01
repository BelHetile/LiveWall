fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/platform/display_snapshot.m");
    cc::Build::new()
        .file("src/platform/display_snapshot.m")
        .flag("-fobjc-arc")
        .flag("-fno-modules")
        .flag("-Wall")
        .flag("-Wextra")
        .warnings_into_errors(true)
        .compile("livewall_display_snapshot");
    for framework in ["Foundation", "AppKit", "CoreGraphics", "Security"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
