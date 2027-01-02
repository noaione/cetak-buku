fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // `rav1d` and `wpd` x86 assembly reference data tables RIP-relatively, and rustc exports
    // them from the cdylib, making them preemptible: ELF linkers refuse that ("recompile
    // with -fPIC"). `-Bsymbolic` binds them locally (`-Bsymbolic-functions` skips data).
    let family = std::env::var("CARGO_CFG_TARGET_FAMILY").unwrap_or_default();
    let vendor = std::env::var("CARGO_CFG_TARGET_VENDOR").unwrap_or_default();
    if family.split(',').any(|f| f == "unix") && vendor != "apple" {
        println!("cargo:rustc-link-arg-cdylib=-Wl,-Bsymbolic");
    }
}
