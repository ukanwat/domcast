HarfBuzz 8.4.0 sources (Old MIT license, see COPYING), as vendored by the `harfbuzz-sys` 0.8.0
crate. Only `src/harfbuzz-subset.cc` (the subsetter amalgamation, which includes the parts of
HarfBuzz it needs) is compiled, by `../build.rs` with the `harfbuzz` feature.
