//! The structured timeline encoding (SCHEMA.md §1.1): the document's JSON text as columns.
//!
//! The JSON is the logical model; this is only its byte encoding. [`decode`] gives back exactly
//! the bytes [`encode`] was given, so everything above the container reads and writes JSON.
//!
//! Like values are stored together, in one column per use (the key a value is under, an
//! attribute's name, an array position): times and ids as differences from the one before,
//! strings once and then by index, object shapes and element heads once, and a DOM node that
//! is the same as when it was last written as just its id. Gzip then sees short, regular runs.

use crate::codec::{DcastError, MAX_JSON_DEPTH, Result};
use std::collections::HashMap;

/// The JSON may be at most this many times the stored (gzipped) section: a still page restates
/// its keyframe in a few bytes, so this is far above gzip's own limit (SCHEMA.md §1).
pub const MAX_TIMELINE_RATIO: u64 = 1024;

const TEXT: usize = 0;
const HASH: usize = 1;
const URL: &[u8] = crate::schema::ASSET_URL_PREFIX.as_bytes();
/// Value kinds; `FIXED + d` is a number with `d` decimals, `SHAPE + i` an object of shape `i`.
const STR: u64 = 3;
const RAW: u64 = 4;
const F32: u64 = 5;
const ARR: u64 = 6;
const NODE: u64 = 7;
const FIXED: u64 = 8;
const SHAPE: u64 = 15;
/// Parts of a node after its id and tag; `ATTRS + n` is an object of `n` strings.
const VALUE: u64 = 0;
const CHILDREN: u64 = 1;
const TEXT_PART: u64 = 2;
const ATTRS: u64 = 3;
/// The context of the names in shapes and heads. No JSON key is a lone quote.
const NAMES: &[u8] = b"\"";

/// A context's columns, one per role; a column is numbered when first used.
#[derive(Clone, Copy)]
enum Role { Kind, Str, Len, Num, Head, Id, F0, F1, F2, F3 }

fn bad(what: &'static str) -> DcastError {
    DcastError::Timeline(what)
}

fn is_hash(s: &[u8]) -> bool {
    s.len() == 16 && s.iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

/// The context of an array's element: its position in a short (tuple-like) array.
fn element_context(ctx: &[u8], len: usize, i: usize) -> Vec<u8> {
    let mut c = ctx.to_vec();
    c.push(if len <= 3 { b'0' + i as u8 } else { b'*' });
    c
}

/// The context of an object's value: its key, except that all assets share one.
fn member_context(key: &[u8]) -> &[u8] {
    if is_hash(key) { b"" } else { key }
}

fn attr_context(name: &[u8]) -> Vec<u8> {
    [b"@", name].concat()
}

// ---- JSON text as a tree of slices ----

enum Json<'a> {
    Null,
    True,
    False,
    Num(&'a [u8]),
    /// The text between the quotes, escapes as written.
    Str(&'a [u8]),
    Arr(Vec<Json<'a>>, &'a [u8]),
    Obj(Vec<(&'a [u8], Json<'a>)>),
}

struct Parser<'a> { b: &'a [u8], i: usize }

impl<'a> Parser<'a> {
    fn eat(&mut self, c: u8) -> Option<()> {
        (self.b.get(self.i) == Some(&c)).then(|| self.i += 1)
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        self.eat(b'"')?;
        let s = self.i;
        loop {
            match *self.b.get(self.i)? {
                b'"' => break,
                b'\\' => self.i += 2,
                0 => return None,
                _ => self.i += 1,
            }
        }
        self.i += 1;
        Some(&self.b[s..self.i - 1])
    }

    fn value(&mut self) -> Option<Json<'a>> {
        let s = self.i;
        let mut word = |w: &[u8], v| self.b[s..].starts_with(w).then(|| { self.i += w.len(); v });
        Some(match *self.b.get(s)? {
            b'n' => word(b"null", Json::Null)?,
            b't' => word(b"true", Json::True)?,
            b'f' => word(b"false", Json::False)?,
            b'"' => Json::Str(self.string()?),
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                if self.eat(b']').is_none() {
                    loop {
                        a.push(self.value()?);
                        if self.eat(b',').is_none() { break }
                    }
                    self.eat(b']')?;
                }
                Json::Arr(a, &self.b[s..self.i])
            }
            b'{' => {
                self.i += 1;
                let mut o = Vec::new();
                if self.eat(b'}').is_none() {
                    loop {
                        let k = self.string()?;
                        self.eat(b':')?;
                        o.push((k, self.value()?));
                        if self.eat(b',').is_none() { break }
                    }
                    self.eat(b'}')?;
                }
                Json::Obj(o)
            }
            _ => {
                while self.b.get(self.i).is_some_and(|c| matches!(c, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E')) {
                    self.i += 1;
                }
                if self.i == s { return None }
                Json::Num(&self.b[s..self.i])
            }
        })
    }
}

/// `s` as an integer over `10^d`, when that writes back as exactly `s`.
fn fixed(s: &[u8]) -> Option<(usize, i64)> {
    if s.len() > 15 { return None }
    let digits = s.strip_prefix(b"-").unwrap_or(s);
    let (int, dec) = match digits.iter().position(|&b| b == b'.') {
        Some(p) => (&digits[..p], &digits[p + 1..]),
        None => (digits, &digits[digits.len()..]),
    };
    let ok = !int.is_empty()
        && int.iter().chain(dec).all(u8::is_ascii_digit)
        && (int.len() == 1 || int[0] != b'0')
        && dec.len() <= 6
        && (int.len() + dec.len() == digits.len()) == dec.is_empty();
    if !ok { return None }
    let x = int.iter().chain(dec).fold(0i64, |x, b| x * 10 + i64::from(b - b'0'));
    if digits.len() == s.len() { Some((dec.len(), x)) } else { (x != 0).then_some((dec.len(), -x)) }
}

/// `s` as a single-precision float, when its shortest double-precision decimal is exactly `s`.
fn float32(s: &[u8]) -> Option<f32> {
    let s = std::str::from_utf8(s).ok()?;
    let x: f64 = s.parse().ok()?;
    let f = x as f32;
    ((1e-3..1e9).contains(&x.abs()) && s.contains('.') && f64::from(f) == x && x.to_string() == s).then_some(f)
}

/// A node's id, tag, other parts, and whole text.
type Node<'v, 'a> = (i64, &'a [u8], &'v [Json<'a>], &'a [u8]);

/// A DOM node as the JSON has it: `[id, tag, ...]`.
fn as_node<'v, 'a>(v: &'v Json<'a>) -> Option<Node<'v, 'a>> {
    let Json::Arr(a, text) = v else { return None };
    let [Json::Num(id), Json::Str(tag), rest @ ..] = a.as_slice() else { return None };
    match fixed(id)? {
        (0, id) if id >= 0 => Some((id, tag, rest, text)),
        _ => None,
    }
}

// ---- Encoder ----

#[derive(Default)]
struct EncCtx<'a> { cols: [Option<usize>; 10], strings: HashMap<&'a [u8], u64>, num: [i64; 7] }

/// An element head: its tag, and each part's kind and names.
type HeadKey<'a> = (&'a [u8], Vec<(u64, Vec<&'a [u8]>)>);

#[derive(Default)]
struct Encoder<'a> {
    cols: Vec<Vec<u8>>,
    index: HashMap<Vec<u8>, usize>,
    ctx: Vec<EncCtx<'a>>,
    shapes: HashMap<Vec<&'a [u8]>, u64>,
    heads: HashMap<HeadKey<'a>, u64>,
    /// Each node's JSON when last written, and the last id inside it.
    nodes: HashMap<i64, (&'a [u8], i64)>,
    last_id: i64,
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v > 127 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
}

fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

impl<'a> Encoder<'a> {
    fn context(&mut self, name: &[u8]) -> usize {
        if let Some(&i) = self.index.get(name) { return i }
        self.ctx.push(EncCtx::default());
        self.index.insert(name.to_vec(), self.ctx.len() - 1);
        self.ctx.len() - 1
    }

    fn col(&mut self, c: usize, role: Role) -> &mut Vec<u8> {
        let i = *self.ctx[c].cols[role as usize].get_or_insert_with(|| {
            self.cols.push(Vec::new());
            self.cols.len() - 1
        });
        &mut self.cols[i]
    }

    fn put(&mut self, c: usize, role: Role, v: u64) {
        put_varint(self.col(c, role), v);
    }

    fn raw(&mut self, s: &[u8]) {
        self.cols[TEXT].extend_from_slice(s);
        self.cols[TEXT].push(0);
    }

    fn string(&mut self, c: usize, s: &'a [u8]) {
        if let Some(&i) = self.ctx[c].strings.get(s) { return self.put(c, Role::Str, i + 3) }
        let n = self.ctx[c].strings.len() as u64;
        self.ctx[c].strings.insert(s, n);
        let (kind, hash) = match s.strip_prefix(URL) {
            Some(h) => (2, h),
            None => (1, s),
        };
        if is_hash(hash) {
            self.put(c, Role::Str, kind);
            let bytes = hash.chunks(2).map(|p| p.iter().fold(0, |x, &b| x << 4 | (b as char).to_digit(16).unwrap_or(0) as u8));
            self.cols[HASH].extend(bytes);
        } else {
            self.put(c, Role::Str, 0);
            self.raw(s);
        }
    }

    fn value(&mut self, v: &Json<'a>, ctx: &[u8]) {
        let c = self.context(ctx);
        match v {
            Json::Null => self.put(c, Role::Kind, 0),
            Json::True => self.put(c, Role::Kind, 1),
            Json::False => self.put(c, Role::Kind, 2),
            Json::Str(s) => {
                self.put(c, Role::Kind, STR);
                self.string(c, s);
            }
            Json::Num(s) => {
                if let Some((d, x)) = fixed(s) {
                    self.put(c, Role::Kind, FIXED + d as u64);
                    let prev = std::mem::replace(&mut self.ctx[c].num[d], x);
                    self.put(c, Role::Num, zigzag(x - prev));
                } else if let Some(f) = float32(s) {
                    self.put(c, Role::Kind, F32);
                    for (role, b) in [Role::F0, Role::F1, Role::F2, Role::F3].into_iter().zip(f.to_be_bytes()) {
                        self.col(c, role).push(b);
                    }
                } else {
                    self.put(c, Role::Kind, RAW);
                    self.raw(s);
                }
            }
            Json::Arr(..) if as_node(v).is_some() => {
                self.put(c, Role::Kind, NODE);
                self.node(v);
            }
            Json::Arr(a, _) => {
                self.put(c, Role::Kind, ARR);
                self.put(c, Role::Len, a.len() as u64);
                for (i, x) in a.iter().enumerate() {
                    self.value(x, &element_context(ctx, a.len(), i));
                }
            }
            Json::Obj(o) => {
                let keys: Vec<&[u8]> = o.iter().map(|(k, _)| *k).collect();
                let next = self.shapes.len() as u64;
                match self.shapes.get(&keys) {
                    Some(&i) => self.put(c, Role::Kind, SHAPE + i),
                    None => {
                        self.put(c, Role::Kind, SHAPE + next);
                        self.names(&keys);
                        self.shapes.insert(keys, next);
                    }
                }
                for (k, x) in o {
                    self.value(x, member_context(k));
                }
            }
        }
    }

    fn names(&mut self, names: &[&'a [u8]]) {
        let n = self.context(NAMES);
        self.put(n, Role::Len, names.len() as u64);
        for s in names {
            self.string(n, s);
        }
    }

    fn node(&mut self, v: &Json<'a>) {
        let Some((id, tag, rest, text)) = as_node(v) else { return };
        let n = self.context(NAMES);
        let step = zigzag(id - self.last_id - 1);
        if let Some(&(old, last)) = self.nodes.get(&id)
            && old == text
        {
            self.put(n, Role::Head, 0);
            self.put(n, Role::Id, step);
            self.last_id = last;
            return;
        }
        let parts: Vec<(u64, Vec<&'a [u8]>)> = rest.iter().map(|p| match p {
            Json::Str(_) => (TEXT_PART, vec![]),
            Json::Obj(o) if o.iter().all(|(_, x)| matches!(x, Json::Str(_))) => (ATTRS, o.iter().map(|(k, _)| *k).collect()),
            Json::Arr(a, _) if a.iter().all(|x| as_node(x).is_some()) => (CHILDREN, vec![]),
            _ => (VALUE, vec![]),
        }).collect();
        let key = (tag, parts);
        let next = self.heads.len() as u64;
        let known = self.heads.get(&key).copied();
        self.put(n, Role::Head, known.unwrap_or(next) + 1);
        self.put(n, Role::Id, step);
        self.last_id = id;
        if known.is_none() {
            self.string(n, tag);
            self.put(n, Role::Len, key.1.len() as u64);
            for (kind, names) in &key.1 {
                self.put(n, Role::Len, kind + names.len() as u64);
                for s in names {
                    self.string(n, s);
                }
            }
            self.heads.insert(key, next);
        }
        for p in rest {
            match p {
                Json::Str(s) => {
                    let c = self.context(b"#");
                    self.string(c, s);
                }
                Json::Obj(o) if o.iter().all(|(_, x)| matches!(x, Json::Str(_))) => {
                    for (k, x) in o {
                        let c = self.context(&attr_context(k));
                        if let Json::Str(s) = x { self.string(c, s) }
                    }
                }
                Json::Arr(a, _) if a.iter().all(|x| as_node(x).is_some()) => {
                    let c = self.context(b"#");
                    self.put(c, Role::Len, a.len() as u64);
                    for x in a {
                        self.node(x);
                    }
                }
                _ => self.value(p, tag),
            }
        }
        self.nodes.insert(id, (text, self.last_id));
    }
}

/// The columns of `json` (compact JSON text), or `None` for text this encoding cannot carry
/// byte for byte (whitespace between tokens, malformed JSON). The result is checked by decoding it.
pub fn encode(json: &[u8]) -> Option<Vec<u8>> {
    let cols = on_stack(|| {
        let mut p = Parser { b: json, i: 0 };
        let v = p.value().filter(|_| p.i == json.len())?;
        let mut e = Encoder { cols: vec![Vec::new(); 2], ..Default::default() };
        e.value(&v, b"");
        Some(e.cols)
    })?;
    let mut out = Vec::with_capacity(cols.iter().map(Vec::len).sum::<usize>() + 4 * cols.len());
    put_varint(&mut out, json.len() as u64);
    put_varint(&mut out, cols.len() as u64);
    for c in &cols {
        put_varint(&mut out, c.len() as u64);
    }
    for c in &cols {
        out.extend_from_slice(c);
    }
    decode(&out, json.len() as u64).is_ok_and(|back| back == json).then_some(out)
}

/// The tree walks recurse once or twice per DOM level: natively on a growable stack, like the
/// JSON parse; on WebAssembly the depth limit keeps them in bounds.
fn on_stack<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(not(target_arch = "wasm32"))]
    return stacker::maybe_grow(8 << 20, 16 << 20, f);
    #[cfg(target_arch = "wasm32")]
    f()
}

// ---- Decoder ----

#[derive(Default)]
struct DecCtx { cols: [Option<usize>; 10], strings: Vec<Text>, num: [i64; 7] }

/// Where a text already written lies in the output.
#[derive(Clone, Copy)]
struct Text { start: usize, end: usize }

type Head = (Vec<u8>, Vec<(u64, Vec<Vec<u8>>)>);

struct Decoder<'a> {
    b: &'a [u8],
    /// What is left of each column.
    cols: Vec<std::ops::Range<usize>>,
    used: usize,
    index: HashMap<Vec<u8>, usize>,
    ctx: Vec<DecCtx>,
    names: Vec<Vec<u8>>,
    shapes: Vec<std::rc::Rc<Vec<Vec<u8>>>>,
    heads: Vec<std::rc::Rc<Head>>,
    /// Each node's text in the output when last written, and the last id inside it.
    nodes: HashMap<i64, (Text, i64)>,
    last_id: i64,
    out: Vec<u8>,
    size: usize,
}

fn varint(mut next: impl FnMut() -> Result<u8>) -> Result<u64> {
    let mut v = 0u64;
    for shift in (0..56).step_by(7) {
        let c = next()?;
        v |= u64::from(c & 127) << shift;
        if c < 128 { return Ok(v) }
    }
    Err(bad("a number is too long"))
}

fn unzigzag(v: u64) -> i64 {
    (v >> 1) as i64 ^ -((v & 1) as i64)
}

/// `last + delta`, within the integers a JS number holds.
fn step(last: i64, delta: i64) -> Result<i64> {
    let x = last + delta;
    if x.unsigned_abs() > 1 << 53 { Err(bad("a number is out of range")) } else { Ok(x) }
}

impl Decoder<'_> {
    fn byte(&mut self, col: usize) -> Result<u8> {
        let i = self.cols.get_mut(col).and_then(Iterator::next).ok_or(bad("a column ends early"))?;
        Ok(self.b[i])
    }

    fn context(&mut self, name: &[u8]) -> usize {
        if let Some(&i) = self.index.get(name) { return i }
        self.ctx.push(DecCtx::default());
        self.index.insert(name.to_vec(), self.ctx.len() - 1);
        self.ctx.len() - 1
    }

    fn col(&mut self, c: usize, role: Role) -> usize {
        *self.ctx[c].cols[role as usize].get_or_insert_with(|| {
            self.used += 1;
            self.used - 1
        })
    }

    fn get(&mut self, c: usize, role: Role) -> Result<u64> {
        let col = self.col(c, role);
        varint(|| self.byte(col))
    }

    fn write(&mut self, s: &[u8]) -> Result<()> {
        if s.len() > self.size - self.out.len() { return Err(bad("more JSON than declared")) }
        self.out.extend_from_slice(s);
        Ok(())
    }

    fn copy(&mut self, t: Text) -> Result<()> {
        if t.end - t.start > self.size - self.out.len() { return Err(bad("more JSON than declared")) }
        self.out.extend_from_within(t.start..t.end);
        Ok(())
    }

    /// The next text of the text column.
    fn raw(&mut self) -> Result<std::ops::Range<usize>> {
        let r = self.cols[TEXT].clone();
        let n = self.b[r.clone()].iter().position(|&b| b == 0).ok_or(bad("a text has no end"))?;
        self.cols[TEXT].start += n + 1;
        Ok(r.start..r.start + n)
    }

    /// A string new to its context, whose index said `kind` (0 text, 1 hash, 2 asset URL).
    fn new_string(&mut self, kind: u64) -> Result<Vec<u8>> {
        if kind == 0 {
            let r = self.raw()?;
            return Ok(self.b[r].to_vec());
        }
        let mut s = if kind == 2 { URL.to_vec() } else { Vec::new() };
        for _ in 0..8 {
            s.extend(format!("{:02x}", self.byte(HASH)?).bytes());
        }
        Ok(s)
    }

    fn string(&mut self, c: usize) -> Result<()> {
        let i = self.get(c, Role::Str)?;
        self.write(b"\"")?;
        if i > 2 {
            let t = *self.ctx[c].strings.get(i as usize - 3).ok_or(bad("no such string"))?;
            self.copy(t)?;
        } else {
            let (start, s) = (self.out.len(), self.new_string(i)?);
            self.write(&s)?;
            self.ctx[c].strings.push(Text { start, end: self.out.len() });
        }
        self.write(b"\"")
    }

    fn name(&mut self, n: usize) -> Result<Vec<u8>> {
        let i = self.get(n, Role::Str)?;
        if i > 2 { return self.names.get(i as usize - 3).cloned().ok_or(bad("no such name")) }
        let s = self.new_string(i)?;
        self.names.push(s.clone());
        Ok(s)
    }

    fn name_list(&mut self, n: usize, len: u64) -> Result<Vec<Vec<u8>>> {
        (0..len).map(|_| self.name(n)).collect()
    }

    fn key(&mut self, i: usize, k: &[u8]) -> Result<()> {
        self.write(if i == 0 { b"\"" } else { b",\"" })?;
        self.write(k)?;
        self.write(b"\":")
    }

    fn value(&mut self, ctx: &[u8], depth: usize) -> Result<()> {
        let c = self.context(ctx);
        match self.get(c, Role::Kind)? {
            0 => self.write(b"null"),
            1 => self.write(b"true"),
            2 => self.write(b"false"),
            STR => self.string(c),
            RAW => {
                let r = self.raw()?;
                let b = self.b;
                self.write(&b[r])
            }
            F32 => {
                let mut f = [0; 4];
                for (b, role) in f.iter_mut().zip([Role::F0, Role::F1, Role::F2, Role::F3]) {
                    let col = self.col(c, role);
                    *b = self.byte(col)?;
                }
                self.write(f64::from(f32::from_be_bytes(f)).to_string().as_bytes())
            }
            ARR => {
                let len = self.get(c, Role::Len)? as usize;
                deeper(depth)?;
                self.write(b"[")?;
                for i in 0..len {
                    if i > 0 { self.write(b",")? }
                    self.value(&element_context(ctx, len, i), depth + 1)?;
                }
                self.write(b"]")
            }
            NODE => self.node(depth),
            k if k < SHAPE => {
                let d = (k - FIXED) as usize;
                let x = step(self.ctx[c].num[d], unzigzag(self.get(c, Role::Num)?))?;
                self.ctx[c].num[d] = x;
                let mut s = format!("{:0w$}", x.unsigned_abs(), w = d + 1);
                if d > 0 { s.insert(s.len() - d, '.') }
                if x < 0 { s.insert(0, '-') }
                self.write(s.as_bytes())
            }
            k => {
                let i = (k - SHAPE) as usize;
                if i == self.shapes.len() {
                    let n = self.context(NAMES);
                    let len = self.get(n, Role::Len)?;
                    let keys = self.name_list(n, len)?;
                    self.shapes.push(keys.into());
                }
                let keys = self.shapes.get(i).cloned().ok_or(bad("no such shape"))?;
                deeper(depth)?;
                self.write(b"{")?;
                for (i, k) in keys.iter().enumerate() {
                    self.key(i, k)?;
                    self.value(member_context(k), depth + 1)?;
                }
                self.write(b"}")
            }
        }
    }

    fn node(&mut self, depth: usize) -> Result<()> {
        let n = self.context(NAMES);
        let h = self.get(n, Role::Head)? as usize;
        let id = step(self.last_id, unzigzag(self.get(n, Role::Id)?) + 1)?;
        self.last_id = id;
        if h == 0 {
            let &(text, last) = self.nodes.get(&id).ok_or(bad("no such node"))?;
            self.last_id = last;
            return self.copy(text);
        }
        if h == self.heads.len() + 1 {
            let tag = self.name(n)?;
            let mut parts = Vec::new();
            for _ in 0..self.get(n, Role::Len)? {
                let kind = self.get(n, Role::Len)?;
                let names = self.name_list(n, kind.saturating_sub(ATTRS))?;
                parts.push((kind.min(ATTRS), names));
            }
            self.heads.push((tag, parts).into());
        }
        let head = self.heads.get(h - 1).cloned().ok_or(bad("no such element head"))?;
        let (tag, parts) = &*head;
        let start = self.out.len();
        deeper(depth + 1)?;
        self.write(format!("[{id},\"").as_bytes())?;
        self.write(tag)?;
        self.write(b"\"")?;
        for (kind, names) in parts {
            self.write(b",")?;
            match *kind {
                VALUE => self.value(tag, depth + 1)?,
                CHILDREN => {
                    let c = self.context(b"#");
                    let len = self.get(c, Role::Len)?;
                    self.write(b"[")?;
                    for i in 0..len {
                        if i > 0 { self.write(b",")? }
                        self.node(depth + 2)?;
                    }
                    self.write(b"]")?;
                }
                TEXT_PART => {
                    let c = self.context(b"#");
                    self.string(c)?;
                }
                _ => {
                    self.write(b"{")?;
                    for (i, k) in names.iter().enumerate() {
                        self.key(i, k)?;
                        let c = self.context(&attr_context(k));
                        self.string(c)?;
                    }
                    self.write(b"}")?;
                }
            }
        }
        self.write(b"]")?;
        self.nodes.insert(id, (Text { start, end: self.out.len() }, self.last_id));
        Ok(())
    }
}

fn deeper(depth: usize) -> Result<()> {
    if depth >= MAX_JSON_DEPTH { Err(DcastError::JsonTooDeep { limit: MAX_JSON_DEPTH }) } else { Ok(()) }
}

/// The JSON text of `columns`, at most `limit` bytes. Every read is bounded by its column and
/// every write by the declared length, so the time and memory are bounded for any input.
pub fn decode(columns: &[u8], limit: u64) -> Result<Vec<u8>> {
    let mut at = 0;
    let mut head = || varint(|| { at += 1; columns.get(at - 1).copied().ok_or(bad("the header ends early")) });
    let size = head()?;
    if size > limit {
        return Err(DcastError::InflateLimit { declared: size, limit });
    }
    let n = head()?;
    if n < 2 || n > columns.len() as u64 { return Err(bad("the column count")) }
    let lens = (0..n).map(|_| head()).collect::<Result<Vec<_>>>()?;
    let mut cols = Vec::with_capacity(lens.len());
    for len in lens {
        let end = at.checked_add(len as usize).filter(|&e| e <= columns.len()).ok_or(bad("a column passes the end"))?;
        cols.push(at..end);
        at = end;
    }
    if at != columns.len() { return Err(bad("bytes after the last column")) }
    let mut d = Decoder {
        b: columns, cols, used: 2, index: HashMap::new(), ctx: Vec::new(), names: Vec::new(), shapes: Vec::new(),
        heads: Vec::new(), nodes: HashMap::new(), last_id: 0, out: Vec::new(), size: size as usize,
    };
    on_stack(|| d.value(b"", 0))?;
    if d.out.len() != d.size || d.cols.iter().any(|c| !c.is_empty()) {
        return Err(bad("the JSON is not as long as declared"));
    }
    Ok(d.out)
}
