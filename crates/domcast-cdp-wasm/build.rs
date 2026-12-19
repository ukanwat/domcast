fn main() {
    // Deep DOMs nest two JSON levels per DOM level and are parsed without a recursion limit:
    // give the wasm module an 8 MiB stack (the default is 1 MiB).
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-link-arg=-zstack-size=8388608");
    }
}
