//! subset <font> <characters> <out>: a font's subset, for the player's Chrome tests.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let font = std::fs::read(&a[1]).expect("font");
    let sub = domcast_opt::subset_font(&font, "font/ttf", &a[2].chars().collect()).expect("a subset").0;
    std::fs::write(&a[3], sub).expect("write");
}
