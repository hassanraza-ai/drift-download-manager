//! Link the macOS update controller only for publisher builds. A plain
//! checkout must remain usable without an SDK download or a configured feed.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(drift_sparkle)");
    println!("cargo:rerun-if-env-changed=DRIFT_SPARKLE_DIR");
    println!("cargo:rerun-if-changed=src/ui/sparkle.m");
    let Some(folder) = env::var_os("DRIFT_SPARKLE_DIR") else {
        return;
    };
    assert_eq!(env::var("CARGO_CFG_TARGET_OS").unwrap(), "macos");
    let directory = PathBuf::from(folder).canonicalize().unwrap();
    let framework = directory.join("Sparkle.framework");
    assert!(framework.join("Sparkle").is_file());
    println!("cargo:rerun-if-changed={}", framework.display());
    let object = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("sparkle.o");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => panic!("unsupported Sparkle architecture"),
    };
    let status = Command::new("xcrun")
        .args(["clang", "-arch", arch, "-fobjc-arc", "-fmodules", "-F"])
        .arg(&directory)
        .args(["-c", "src/ui/sparkle.m", "-o"])
        .arg(&object)
        .status()
        .expect("macOS developer tools required");
    assert!(status.success(), "could not compile the Sparkle controller");
    println!("cargo:rustc-cfg=drift_sparkle");
    println!("cargo:rustc-link-search=framework={}", directory.display());
    println!("cargo:rustc-link-lib=framework=Sparkle");
    println!("cargo:rustc-link-arg={}", object.display());
    println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
}
