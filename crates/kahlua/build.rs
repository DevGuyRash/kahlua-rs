//! Sets `cfg(jit)` where the JIT tier runs: the `jit` feature on x86-64 Unix (`docs/jit.md`).

fn main() {
    println!("cargo::rustc-check-cfg=cfg(jit)");
    let feature = std::env::var_os("CARGO_FEATURE_JIT").is_some();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|arch| arch == "x86_64");
    let unix = std::env::var("CARGO_CFG_TARGET_FAMILY").is_ok_and(|family| family.split(',').any(|f| f == "unix"));
    if feature && arch && unix {
        println!("cargo::rustc-cfg=jit");
    }
}
