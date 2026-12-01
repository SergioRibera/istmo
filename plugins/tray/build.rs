fn main() {
    // The contract and manifest handover, for istmo apps.
    #[cfg(feature = "istmo")]
    istmo_build::emit();
    #[cfg(not(feature = "istmo"))]
    println!("cargo::rerun-if-changed=build.rs");
}
