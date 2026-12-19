//! The glyphs an AAT font's `morx` table (Apple's glyph substitution: ligatures, alternates,
//! contextual forms) can put in place of the glyphs of some text. HarfBuzz's subsetter keeps
//! `morx` but does not follow it, so without these a subset draws nothing where a substitution
//! applies.

use std::collections::{BTreeMap, BTreeSet};
use ttf_parser::{Face, Tag};

/// Every glyph `morx` can produce from `chars`, whatever features a page turns on: single and
/// contextual substitutions and ligatures are followed from the characters' glyphs (and from each
/// other's results), and every inserted glyph is included. Empty for a font without `morx`.
/// `None` when the table can't be read in full, or for its predecessor `mort`: the glyphs are
/// not known, so the font must not be subset.
pub fn substitutes(sfnt: &[u8], chars: &BTreeSet<char>) -> Option<BTreeSet<u16>> {
    let face = Face::parse(sfnt, 0).ok()?;
    let table = |t: &[u8; 4]| face.raw_face().table(Tag::from_bytes(t));
    let Some(morx) = table(b"morx") else {
        return table(b"mort").is_none().then(BTreeSet::new);
    };
    let count = face.number_of_glyphs();
    let mut glyphs: BTreeSet<u16> = BTreeSet::new();
    let mut pairs: Vec<(u16, u16)> = Vec::new();
    let mut ligatures: Vec<Ligatures> = Vec::new();
    let mut at = 8;
    for _ in 0..u32_at(morx, 4)? {
        let (len, features, subtables) = (u32_at(morx, at + 4)?, u32_at(morx, at + 8)?, u32_at(morx, at + 12)?);
        let chain = morx.get(at..at.checked_add(len)?)?;
        let mut sub = 16usize.checked_add(features.checked_mul(12)?)?;
        for _ in 0..subtables {
            let len = u32_at(chain, sub)?;
            let body = chain.get(sub..sub.checked_add(len)?)?.get(12..)?;
            // State table headers are four u32s; what follows is per type.
            match chain.get(sub + 7)? {
                // Rearrangement: the same glyphs in another order.
                0 => {}
                // Contextual: lookups, by an array of offsets that ends where the first begins.
                1 => {
                    let lookups = body.get(u32_at(body, 16)?..)?;
                    let (mut i, mut end) = (0, lookups.len());
                    while i + 4 <= end {
                        let off = u32_at(lookups, i)?;
                        if off != 0 {
                            end = end.min(off);
                            lookup(lookups.get(off..)?, count, &mut pairs)?;
                        }
                        i += 4;
                    }
                }
                2 => ligatures.push(Ligatures::parse(body, count)?),
                4 => lookup(body, count, &mut pairs)?,
                5 => glyphs.extend(list(body.get(u32_at(body, 16)?..)?)),
                _ => return None,
            }
            sub += len;
        }
        at += len;
    }
    let mut reached: BTreeSet<u16> = chars.iter().filter_map(|c| face.glyph_index(*c)).map(|g| g.0).chain(glyphs).collect();
    loop {
        let before = reached.len();
        reached.extend(pairs.iter().filter(|(from, _)| reached.contains(from)).map(|(_, to)| *to).collect::<Vec<_>>());
        for l in &mut ligatures {
            l.follow(&mut reached);
        }
        if reached.len() == before {
            break;
        }
    }
    // (0xFFFF deletes a glyph; a list read to the end of its subtable may hold other values.)
    reached.retain(|g| *g < count);
    Some(reached)
}

/// A ligature subtable. Its state machine puts glyphs on a stack (by their class); an action then
/// takes some off, adds up a number for each and draws the ligature with that number.
struct Ligatures<'a> {
    /// The glyphs of each class (1: the glyphs in no other; 2: a deleted glyph).
    classes: BTreeMap<u16, Vec<u16>>,
    listed: BTreeSet<u16>,
    /// The classes whose glyphs go on the stack.
    stacked: BTreeSet<u16>,
    /// The actions, by the first of their steps, with the class of the glyph on top of the stack
    /// if it is known.
    actions: BTreeSet<(Option<u16>, usize)>,
    steps: &'a [u8],
    numbers: &'a [u8],
    ligatures: &'a [u8],
    /// Those made so far: each goes back on the stack.
    made: BTreeSet<u16>,
}

impl<'a> Ligatures<'a> {
    fn parse(body: &'a [u8], count: u16) -> Option<Self> {
        let part = |i: usize| body.get(u32_at(body, 4 * i)?..);
        let (states, entries) = (part(2)?, part(3)?);
        let columns = u32_at(body, 0)?;
        let mut pairs = Vec::new();
        lookup(part(1)?, count, &mut pairs)?;
        let mut classes: BTreeMap<u16, Vec<u16>> = BTreeMap::from([(2, vec![0xFFFF])]);
        for (g, c) in &pairs {
            classes.entry(*c).or_default().push(*g);
        }
        let listed = pairs.into_iter().filter(|(_, c)| *c != 1).map(|(g, _)| g).collect();
        let (mut stacked, mut actions) = (BTreeSet::new(), BTreeSet::new());
        // Every state from the two it starts in.
        let (mut seen, mut todo) = (BTreeSet::from([0u16, 1]), vec![0u16, 1]);
        while let Some(state) = todo.pop() {
            for c in 0..columns {
                let e = 6 * u16_at(states, 2 * (state as usize * columns + c))? as usize;
                let (next, flags, action) = (u16_at(entries, e)?, u16_at(entries, e + 2)?, u16_at(entries, e + 4)?);
                let class = u16::try_from(c).ok()?;
                let stacks = flags & 0x8000 != 0;
                if stacks {
                    stacked.insert(class);
                }
                if flags & 0x2000 != 0 {
                    actions.insert((stacks.then_some(class), action as usize));
                }
                if seen.insert(next) {
                    todo.push(next);
                }
            }
        }
        Some(Self { classes, listed, stacked, actions, steps: part(4)?, numbers: part(5)?, ligatures: part(6)?, made: BTreeSet::new() })
    }

    /// Adds the ligatures of `reached` glyphs. At least those: which glyphs meet on the stack is
    /// not followed, only that each can be there.
    fn follow(&mut self, reached: &mut BTreeSet<u16>) {
        let of = |class: u16| -> Vec<u16> {
            let listed = self.classes.get(&class).into_iter().flatten().copied().filter(|g| *g == 0xFFFF || reached.contains(g));
            let rest = reached.iter().copied().filter(|g| class == 1 && !self.listed.contains(g));
            listed.chain(rest).collect()
        };
        let stacked: Vec<u16> = self.stacked.iter().flat_map(|c| of(*c)).chain(self.made.iter().copied()).collect();
        let tops: BTreeMap<u16, Vec<u16>> = self.actions.iter().filter_map(|(c, _)| c.map(|c| (c, of(c)))).collect();
        let count = self.ligatures.len() / 2;
        let mut made = BTreeSet::new();
        for (class, first) in &self.actions {
            let mut taken = class.map_or(&stacked, |c| &tops[&c]);
            // The sums so far (numbers are not negative: one past the ligatures stays there).
            let mut sums = BTreeSet::from([0usize]);
            let mut at = *first;
            while let (Some(step), false) = (u32_at(self.steps, 4 * at), sums.is_empty()) {
                // 30 bits, signed.
                let offset = i64::from((step as u32) << 2).wrapping_sub(if step & 0x2000_0000 != 0 { 1 << 32 } else { 0 }) >> 2;
                let add: BTreeSet<usize> = taken
                    .iter()
                    .filter_map(|g| Some(u16_at(self.numbers, usize::try_from(2 * (i64::from(*g) + offset)).ok()?)? as usize))
                    .collect();
                sums = sums.iter().flat_map(|s| add.iter().map(move |a| s + a)).filter(|s| *s < count).collect();
                if step & 0xC000_0000 != 0 {
                    made.extend(sums.iter().filter_map(|s| u16_at(self.ligatures, 2 * s)));
                }
                if step & 0x8000_0000 != 0 {
                    break;
                }
                taken = &stacked;
                at += 1;
            }
        }
        reached.extend(&made);
        self.made.extend(made);
    }
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(o..o.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(o..o.checked_add(4)?)?.try_into().ok()?) as usize)
}

fn list(b: &[u8]) -> impl Iterator<Item = u16> + '_ {
    b.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c))
}

/// The (glyph, substitute) pairs of an AAT lookup table with u16 values.
fn lookup(b: &[u8], count: u16, out: &mut Vec<(u16, u16)>) -> Option<()> {
    // Binary search tables: unit size and count at 2 and 4, units from 12.
    let units = || -> Option<_> {
        let (size, n) = (u16_at(b, 2)? as usize, u16_at(b, 4)? as usize);
        Some((0..n).map(move |i| 12 + i * size))
    };
    match u16_at(b, 0)? {
        0 => {
            for g in 0..count {
                out.push((g, u16_at(b, 2 + 2 * g as usize)?));
            }
        }
        format @ (2 | 4) => {
            for u in units()? {
                let (last, first, v) = (u16_at(b, u)?, u16_at(b, u + 2)?, u16_at(b, u + 4)?);
                if (last, first) == (0xFFFF, 0xFFFF) {
                    continue; // the closing unit, when it is counted
                }
                for g in first..=last {
                    out.push((g, if format == 2 { v } else { u16_at(b, v as usize + 2 * (g - first) as usize)? }));
                }
            }
        }
        6 => {
            for u in units()? {
                out.push((u16_at(b, u)?, u16_at(b, u + 2)?));
            }
        }
        8 => {
            let (first, n) = (u16_at(b, 2)?, u16_at(b, 4)?);
            for i in 0..n {
                out.push((first.checked_add(i)?, u16_at(b, 6 + 2 * i as usize)?));
            }
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text with "f" and "i" keeps the outline of the "fi" ligature, which only `morx` reaches;
    /// a damaged `morx` is said to be unknown, never guessed.
    #[test]
    fn a_morx_ligature_is_reached_from_its_letters() {
        let Ok(d) = std::fs::read("/System/Library/Fonts/HelveticaNeue.ttc") else {
            return; // not a Mac
        };
        let face = Face::parse(&d, 0).unwrap();
        let mut font = b"\0\x01\0\0".to_vec();
        let records: Vec<_> = face.raw_face().table_records.into_iter().collect();
        font.extend((records.len() as u16).to_be_bytes());
        font.extend([0; 6]);
        let mut at = 12 + 16 * records.len();
        let mut body = Vec::new();
        let mut morx = 0;
        for r in &records {
            let t = face.raw_face().table(r.tag).unwrap();
            if r.tag == Tag::from_bytes(b"morx") {
                morx = at;
            }
            font.extend(r.tag.to_bytes());
            font.extend([0; 4]);
            font.extend((at as u32).to_be_bytes());
            font.extend((t.len() as u32).to_be_bytes());
            body.extend_from_slice(t);
            body.resize(body.len().next_multiple_of(4), 0);
            at = 12 + 16 * records.len() + body.len();
        }
        font.extend(body);
        let fi = face.glyph_index('\u{fb01}').unwrap();
        let sub = crate::hb::subset(&font, &"fi".chars().collect(), crate::Features::All).unwrap();
        let sub = Face::parse(&sub, 0).unwrap();
        assert!(sub.glyph_index('f').is_some(), "its (0,1) character map is kept");
        assert_eq!(sub.glyph_bounding_box(fi), face.glyph_bounding_box(fi));
        assert!(sub.glyph_bounding_box(face.glyph_index('Q').unwrap()).is_none());
        // The first chain's length runs past the table.
        font[morx + 12..morx + 16].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(substitutes(&font, &"fi".chars().collect()).is_none());
    }

    /// A ligature is reached when all its parts are: Menlo has 800, nearly all of a letter and
    /// combining marks. (Those of its letters with the marks: what the letters and one mark make.)
    #[test]
    fn only_ligatures_of_the_characters_are_reached() {
        let Ok(d) = std::fs::read("/System/Library/Fonts/Menlo.ttc") else {
            return; // not a Mac
        };
        let at = u32_at(&d, 12).unwrap();
        // (The collection's first face as a font: its header in front, the offsets are the file's.)
        let tables = u16_at(&d, at + 4).unwrap() as usize;
        let mut font = d.clone();
        font.copy_within(at..at + 12 + 16 * tables, 0);
        let face = Face::parse(&font, 0).unwrap();
        let letters: BTreeSet<char> = (' '..='~').collect();
        let with = |more: &str| substitutes(&font, &letters.iter().copied().chain(more.chars()).collect()).unwrap();
        let plain = with("");
        assert!(plain.len() < 200, "{}", plain.len());
        let acute = face.glyph_index('\u{e1}').unwrap().0;
        assert!(!plain.contains(&acute) && with("\u{301}").contains(&acute));
        // Two marks on a letter: the ligature of a ligature.
        let two = face.glyph_index('\u{1ea5}').map(|g| g.0);
        assert!(two.is_none_or(|g| !with("\u{301}").contains(&g)));
    }
}
