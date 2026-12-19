//! Platform font files of the host the browser runs on (SCHEMA.md §3.3).
//!
//! The engine learns from Chrome which platform faces rendered the page's text
//! (`CSS.getPlatformFontsForNode`, by PostScript name); CDP never hands out the font files, so the
//! host that launched the browser reads them from its own font directories. A face is found by
//! its PostScript name: the `name` table's (ID 6) or a variable font's named instance (`fvar`;
//! CoreText calls one the font gives no PostScript name `<the font's>_<instance>`).
//! One face of a collection (`.ttc`) is written out as a standalone font.

use crate::engine::{FontFiles, PlatformFace};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Where a face lives: its file and its index in a collection.
#[derive(Debug, Clone)]
struct Located {
    path: PathBuf,
    index: u32,
}

/// The host's font files, indexed by PostScript name. The index is built on a thread from the
/// start (reading every font file's headers takes up to a second), so the first face asked for
/// waits only for what is left of it.
/// One index per process (the machine's fonts are the same for every recording in it).
#[derive(Default)]
pub struct HostFonts;

static INDEX: std::sync::OnceLock<HashMap<String, Located>> = std::sync::OnceLock::new();
static BUILDING: std::sync::Once = std::sync::Once::new();

impl HostFonts {
    pub fn new() -> Self {
        BUILDING.call_once(|| {
            std::thread::spawn(|| {
                INDEX.get_or_init(|| {
                    let mut map = HashMap::new();
                    for dir in font_dirs() {
                        index_dir(&dir, &mut map, 0);
                    }
                    map
                });
            });
        });
        Self
    }

    fn index(&mut self) -> &'static HashMap<String, Located> {
        // Waits for the build when it is still running (callers ask `ready` first).
        INDEX.wait()
    }
}

impl FontFiles for HostFonts {
    fn ready(&mut self) -> bool {
        INDEX.get().is_some()
    }

    fn face(&mut self, postscript: &str) -> Option<PlatformFace> {
        let index = self.index();
        let load = |at: &Located| platform_face(&std::fs::read(&at.path).ok()?, at.index);
        match index.get(postscript) {
            Some(at) => load(at),
            None => load(index.get(postscript.rsplit_once('_')?.0)?).filter(|f| f.variable),
        }
    }
}

/// The directories the platform's font system reads (Chrome resolves faces from the same ones:
/// CoreText on macOS, fontconfig's defaults on Linux), in a fixed order: the first file naming
/// a PostScript name wins.
fn font_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        dirs.extend(["/System/Library/Fonts", "/Library/Fonts"].map(PathBuf::from));
        dirs.extend(home.iter().map(|h| h.join("Library/Fonts")));
        // Fonts macOS downloads on demand (MobileAsset).
        dirs.push(PathBuf::from("/System/Library/AssetsV2"));
    } else {
        if let Some(d) = std::env::var_os("XDG_DATA_HOME") {
            dirs.push(PathBuf::from(d).join("fonts"));
        }
        dirs.extend(home.iter().flat_map(|h| [h.join(".local/share/fonts"), h.join(".fonts")]));
        dirs.extend(["/usr/local/share/fonts", "/usr/share/fonts"].map(PathBuf::from));
    }
    dirs
}

fn index_dir(dir: &Path, map: &mut HashMap<String, Located>, depth: u32) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            if depth < 8 {
                index_dir(&p, map, depth + 1);
            }
            continue;
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "otc") {
            for (name, index) in postscript_names(&p).unwrap_or_default() {
                map.entry(name).or_insert_with(|| Located { path: p.clone(), index });
            }
        }
    }
}

fn read_at(f: &mut File, off: u64, len: usize) -> Option<Vec<u8>> {
    f.seek(SeekFrom::Start(off)).ok()?;
    let mut b = vec![0; len];
    f.read_exact(&mut b).ok()?;
    Some(b)
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// The PostScript names a font file holds, with their face index: each face's own and its
/// variable named instances'. Reads only the headers and the `name` / `fvar` tables.
fn postscript_names(path: &Path) -> Option<Vec<(String, u32)>> {
    let mut f = File::open(path).ok()?;
    let head = read_at(&mut f, 0, 12)?;
    let offsets: Vec<u32> = if &head[0..4] == b"ttcf" {
        let n = u32_at(&head, 8)?.min(256);
        let b = read_at(&mut f, 12, 4 * n as usize)?;
        (0..n as usize).filter_map(|i| u32_at(&b, 4 * i)).collect()
    } else {
        vec![0]
    };
    let mut out = Vec::new();
    for (index, off) in offsets.into_iter().enumerate() {
        let dir = read_at(&mut f, off as u64, 12)?;
        let n = u16_at(&dir, 4)? as usize;
        let recs = read_at(&mut f, off as u64 + 12, 16 * n)?;
        let table = |tag: &[u8; 4], f: &mut File| -> Option<Vec<u8>> {
            let i = (0..n).find(|i| &recs[16 * i..16 * i + 4] == tag)?;
            let (o, l) = (u32_at(&recs, 16 * i + 8)?, u32_at(&recs, 16 * i + 12)?);
            read_at(f, o as u64, (l as usize).min(4 << 20))
        };
        let Some(name) = table(b"name", &mut f) else { continue };
        let names = ttf_parser::name::Table::parse(&name)?;
        // Unicode records, else (older macOS fonts have only these) Macintosh Roman ones, whose
        // PostScript names are ASCII.
        let lookup = |id: u16| {
            let mut recs = names.names.into_iter().filter(|n| n.name_id == id);
            recs.clone().filter(|n| n.is_unicode()).find_map(|n| n.to_string()).or_else(|| {
                recs.find(|n| n.platform_id == ttf_parser::PlatformId::Macintosh && n.encoding_id == 0 && n.name.is_ascii())
                    .map(|n| String::from_utf8_lossy(n.name).into_owned())
            })
        };
        if let Some(ps) = lookup(6) {
            out.push((ps, index as u32));
        }
        if let Some(fvar) = table(b"fvar", &mut f) {
            for id in fvar_instance_ps_ids(&fvar) {
                if let Some(ps) = lookup(id) {
                    out.push((ps, index as u32));
                }
            }
        }
    }
    Some(out)
}

/// The `postScriptNameID`s of a `fvar` table's named instances.
fn fvar_instance_ps_ids(fvar: &[u8]) -> Vec<u16> {
    let (Some(axes_off), Some(axis_count), Some(axis_size), Some(count), Some(size)) =
        (u16_at(fvar, 4), u16_at(fvar, 8), u16_at(fvar, 10), u16_at(fvar, 12), u16_at(fvar, 14))
    else {
        return Vec::new();
    };
    let (axis_count, size) = (axis_count as usize, size as usize);
    // The record carries a postScriptNameID only when it is that long.
    if size != axis_count * 4 + 6 {
        return Vec::new();
    }
    let start = axes_off as usize + axis_count * axis_size as usize;
    (0..count as usize).filter_map(|i| u16_at(fvar, start + i * size + 4 + axis_count * 4)).filter(|id| *id != 0xFFFF).collect()
}

/// One face of `data` (a font or a collection) as a standalone font, with the `@font-face`
/// descriptors that make CSS font matching treat it as the platform did: its weight, style and
/// width, or the ranges of its variation axes. `None` for a font with Apple's older axes
/// (Skia), which count in multiples of the regular (its default is 1), not in CSS's units: no
/// descriptors pick its weights, and the only system that has it draws it right by its name.
pub fn platform_face(data: &[u8], index: u32) -> Option<PlatformFace> {
    let face = ttf_parser::Face::parse(data, index).ok()?;
    let bytes = if data.get(0..4) == Some(b"ttcf") { extract_face(data, index)? } else { data.to_vec() };
    let axis = |tag: &[u8; 4]| face.variation_axes().into_iter().find(|a| a.tag == ttf_parser::Tag::from_bytes(tag));
    if [b"wght", b"wdth"].into_iter().filter_map(axis).any(|a| a.def_value == 1.0) {
        return None;
    }
    let weight = match axis(b"wght") {
        Some(a) => format!("{} {}", a.min_value, a.max_value),
        None => face.weight().to_number().to_string(),
    };
    let stretch = match axis(b"wdth") {
        Some(a) => format!("{}% {}%", a.min_value, a.max_value),
        None => format!("{}%", [50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0][(face.width().to_number().clamp(1, 9) - 1) as usize]),
    };
    let style = if face.is_italic() {
        "italic"
    } else if face.is_oblique() {
        "oblique"
    } else {
        "normal"
    };
    let mime = if face.tables().cff.is_some() || face.raw_face().table(ttf_parser::Tag::from_bytes(b"CFF2")).is_some() {
        "font/otf"
    } else {
        "font/ttf"
    };
    let variable = face.is_variable();
    Some(PlatformFace { bytes, mime, desc: format!("font-weight:{weight};font-style:{style};font-stretch:{stretch}"), variable })
}

/// Face `index` of a collection, rewritten as a standalone sfnt (its tables, which faces of a
/// collection may share, copied out).
fn extract_face(data: &[u8], index: u32) -> Option<Vec<u8>> {
    let off = u32_at(data, 12 + 4 * index as usize)? as usize;
    let version = u32_at(data, off)?;
    let n = u16_at(data, off + 4)? as usize;
    let mut tables: Vec<([u8; 4], &[u8])> = Vec::with_capacity(n);
    for i in 0..n {
        let r = off + 12 + 16 * i;
        let tag: [u8; 4] = data.get(r..r + 4)?.try_into().ok()?;
        let (o, l) = (u32_at(data, r + 8)? as usize, u32_at(data, r + 12)? as usize);
        tables.push((tag, data.get(o..o.checked_add(l)?)?));
    }
    tables.sort_by_key(|(t, _)| *t);
    let pow = (n as u16).checked_next_power_of_two().map(|p| if p as usize > n { p / 2 } else { p }).unwrap_or(1).max(1);
    let search = pow * 16;
    let mut out = Vec::new();
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&search.to_be_bytes());
    out.extend_from_slice(&(pow.trailing_zeros() as u16).to_be_bytes());
    out.extend_from_slice(&((n as u16) * 16 - search).to_be_bytes());
    let mut at = 12 + 16 * n;
    let mut body = Vec::new();
    for (tag, t) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum(t).to_be_bytes());
        out.extend_from_slice(&(at as u32).to_be_bytes());
        out.extend_from_slice(&(t.len() as u32).to_be_bytes());
        body.extend_from_slice(t);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        at = 12 + 16 * n + body.len();
    }
    out.extend_from_slice(&body);
    Some(out)
}

fn checksum(t: &[u8]) -> u32 {
    t.chunks(4).fold(0u32, |s, c| {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        s.wrapping_add(u32::from_be_bytes(w))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A collection face comes out as a standalone font that parses to the same face.
    #[test]
    fn finds_and_extracts_host_faces() {
        let mut host = HostFonts::new();
        let names: Vec<String> = host.index().keys().cloned().collect();
        if names.is_empty() {
            return; // a host without fonts (minimal container)
        }
        for ps in names.iter().take(40) {
            let Some(face) = host.face(ps) else { continue };
            let f = ttf_parser::Face::parse(&face.bytes, 0).expect("standalone face parses");
            assert!(f.number_of_glyphs() > 0, "{ps}");
            assert!(face.desc.starts_with("font-weight:"), "{}", face.desc);
        }
    }

    /// The bold of a variable font whose instances have no PostScript names, as CoreText calls it,
    /// is that font; a font whose axes are not in CSS's units is left to the viewer.
    #[test]
    fn finds_unnamed_variations() {
        let mut host = HostFonts::new();
        if !host.index().contains_key("STIXTwoText") || !host.index().contains_key("Skia-Regular") {
            return; // not a Mac
        }
        let (regular, bold) = (host.face("STIXTwoText").unwrap(), host.face("STIXTwoText_Bold").expect("the variable font"));
        assert!(bold.variable && bold.bytes == regular.bytes && bold.desc.starts_with("font-weight:400 700;"), "{}", bold.desc);
        assert!(host.face("Menlo_Bold").is_none() && host.face("Menlo-Regular_Bold").is_none());
        assert!(host.face("Skia-Regular").is_none() && host.face("Skia-Regular_Bold").is_none());
    }
}

