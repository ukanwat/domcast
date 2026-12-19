//! With the `harfbuzz` feature: compiles HarfBuzz's subsetter (vendor/harfbuzz, Old MIT) for
//! layout-preserving font subsetting. Native targets only (a C++ compiler; not wasm32).
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(feature = "harfbuzz")]
    cc::Build::new()
        .cpp(true)
        .std("c++11")
        .warnings(false)
        .opt_level(2)
        .define("HB_NO_MT", None)
        .file("vendor/harfbuzz/src/harfbuzz-subset.cc")
        .compile("domcast_harfbuzz_subset");
}
