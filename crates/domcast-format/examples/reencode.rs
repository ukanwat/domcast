//! `reencode [--json] <in.dcast> <out.dcast>`: stores a file's timeline in the other encoding and
//! touches nothing else: the same JSON bytes, the same asset pack.
use domcast_format::{FLAG_STRUCTURED, document_json, timeline};
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let json_out = args.iter().any(|a| a == "--json");
    let paths: Vec<&String> = args.iter().filter(|a| *a != "--json").collect();
    let [input, output] = paths[..] else { panic!("usage: reencode [--json] <in> <out>") };
    let b = std::fs::read(input).expect("read");
    let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let json = document_json(&b).expect("decode");
    let (section, flag) = if json_out { (json, 0) } else { (timeline::encode(&json).expect("compact JSON"), FLAG_STRUCTURED) };
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    gz.write_all(&section).unwrap();
    let gz = gz.finish().unwrap();
    let flags = word(12) & !FLAG_STRUCTURED | flag;
    let out = [&b[..8], &(gz.len() as u32).to_le_bytes(), &flags.to_le_bytes(), &gz, &b[16 + word(8) as usize..]].concat();
    std::fs::write(output, out).expect("write");
}
