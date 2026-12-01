fn main() {
    // Group `IstmoMenu` (Swift namespace and file), Kotlin package
    // `dev.istmo.menu`.
    #[cfg(feature = "istmo")]
    istmo_build::emit_shared_types("IstmoMenu", "dev.istmo.menu");
    #[cfg(not(feature = "istmo"))]
    println!("cargo::rerun-if-changed=build.rs");
}
