//! Names the recompilers this build has, so the code can say
//! `#[cfg(ee_jit)]` instead of repeating the feature and the host list.

/// Hosts each recompiler can generate code for.
const EE: &[&str] = &["x86_64", "aarch64"];
const IOP: &[&str] = &["x86_64", "aarch64"];
const VU1: &[&str] = &["x86_64", "aarch64"];

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let on = std::env::var_os("CARGO_FEATURE_JIT").is_some();
    let mut any = false;
    for (name, hosts) in [("ee_jit", EE), ("iop_jit", IOP), ("vu1_jit", VU1)] {
        println!("cargo::rustc-check-cfg=cfg({name})");
        if on && hosts.contains(&arch.as_str()) {
            println!("cargo::rustc-cfg={name}");
            any = true;
        }
    }
    println!("cargo::rustc-check-cfg=cfg(any_jit)");
    if any {
        println!("cargo::rustc-cfg=any_jit");
    }
}
