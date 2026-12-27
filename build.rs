//! Compiles the playback engine (mac/engine.m) with the system's clang and links Apple's frameworks.
fn main() {
    println!("cargo:rerun-if-changed=mac/engine.m");
    cc::Build::new().file("mac/engine.m").flag("-fobjc-arc").flag("-fmodules").flag("-Wno-unused-parameter").opt_level(2).compile("tcpro_engine");
    for f in ["AVFoundation", "Accelerate", "CoreImage", "CoreMedia", "CoreVideo", "CoreFoundation", "CoreGraphics", "Foundation", "Metal", "QuartzCore", "CoreAudio", "AudioToolbox"] {
        println!("cargo:rustc-link-lib=framework={f}");
    }
}
