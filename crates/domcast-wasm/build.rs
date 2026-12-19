// The module's own (shadow) stack. Decoding and the tree walks after it recurse per DOM level,
// and a file may nest a DOM 1,024 levels deep (SCHEMA.md §1). The linker's default of 1 MiB
// overflows at about 1,100 levels and then corrupts the module's memory; with 8 MiB, the engine's
// native stack limit comes first (about 1,700 levels in V8), which throws a catchable RangeError.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-link-arg-cdylib=-zstack-size=8388608");
    }
}
