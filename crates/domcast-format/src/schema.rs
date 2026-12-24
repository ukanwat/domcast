use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;

/// Format version for `.dcast` v1.
pub const FORMAT_VERSION: u32 = 1;

/// 8-byte file magic + version header: `b"DCAST\x01\x00\x00"`.
pub const MAGIC: &[u8; 8] = b"DCAST\x01\x00\x00";

/// Object fields a reader does not know (SCHEMA.md §4.3).
pub type Extra = serde_json::Map<String, serde_json::Value>;

/// Header flag: archive contains at least one audio track.
pub const FLAG_HAS_AUDIO: u32 = 0x01;
/// Header flag: archive contains console/network trace events.
pub const FLAG_HAS_TRACE: u32 = 0x02;
/// Header flag: archive has passed the zero-trust sanitizer.
pub const FLAG_SANITIZED: u32 = 0x04;
/// Header flags bits 16..31: "must-understand" features (SCHEMA.md §1, §4.3): a reader refuses a
/// file with one it does not implement (`UNSUPPORTED_FEATURE`) rather than misplay it.
pub const FLAGS_MUST_UNDERSTAND: u32 = 0xFFFF_0000;
/// The must-understand bits this reader implements.
pub const FLAGS_UNDERSTOOD: u32 = FLAG_STRUCTURED;
/// Header flag (must-understand): the JSON is stored in the structured timeline encoding
/// ([`crate::timeline`], SCHEMA.md §1.1).
pub const FLAG_STRUCTURED: u32 = 0x0001_0000;

/// URL scheme prefix used for internal asset references.
pub const ASSET_URL_PREFIX: &str = "dcast://a/";

/// Deserialize a JS number (int or float) into `u64`, rounding fractional values.
fn de_u64_round<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    struct U64RoundVisitor;
    impl<'de> Visitor<'de> for U64RoundVisitor {
        type Value = u64;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a non-negative number")
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<u64, E> {
            Ok(v)
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<u64, E> {
            if v < 0 {
                Ok(0)
            } else {
                Ok(v as u64)
            }
        }
        fn visit_f64<E: de::Error>(self, v: f64) -> Result<u64, E> {
            if !v.is_finite() || v <= 0.0 {
                Ok(0)
            } else {
                Ok(v.round() as u64)
            }
        }
    }
    deserializer.deserialize_any(U64RoundVisitor)
}

fn de_opt_u64_round<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<serde_json::Number>::deserialize(deserializer)?;
    Ok(opt.map(|n| {
        if let Some(u) = n.as_u64() {
            u
        } else if let Some(i) = n.as_i64() {
            i.max(0) as u64
        } else if let Some(f) = n.as_f64() {
            if f.is_finite() && f > 0.0 {
                f.round() as u64
            } else {
                0
            }
        } else {
            0
        }
    }))
}

fn de_u32_round<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    let v = de_u64_round(deserializer)?;
    Ok(v.min(u32::MAX as u64) as u32)
}

/// Top-level JSON document stored in the gzipped metadata section of a `.dcast` v1 file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DcastDocument {
    pub v: u32,
    pub meta: DcastMeta,
    #[serde(default)]
    pub assets: BTreeMap<String, AssetEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<AudioTrack>,
    #[serde(default)]
    pub events: Vec<DcastEvent>,
    /// Data-only annotations on the timeline (notes, chapters, callouts); never rendered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<Annotation>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

impl DcastDocument {
    /// The recording's markers: its `mark` events (the one source of truth; `meta.markers` is
    /// only an index of them, rebuilt on every write).
    pub fn markers(&self) -> Vec<MarkerEntry> {
        self.events
            .iter()
            .filter_map(|e| match &e.payload {
                EventPayload::Mark(m) => Some(MarkerEntry {
                    t: e.t,
                    name: m.name.clone(),
                    label: m.label.clone(),
                    target_id: m.id,
                    data: m.data.clone(),
                    extra: Default::default(),
                }),
                _ => None,
            })
            .collect()
    }

    /// A file that has markers only in `meta.markers` (no `mark` events) gets them as events,
    /// so readers never need a second source.
    pub fn upgrade_index_only_markers(&mut self) {
        if self.meta.markers.is_empty() || self.events.iter().any(|e| matches!(e.payload, EventPayload::Mark(_))) {
            return;
        }
        for m in self.meta.markers.clone() {
            let at = self.events.partition_point(|e| e.t <= m.t);
            self.events.insert(
                at,
                DcastEvent::new(
                    m.t,
                    EventPayload::Mark(MarkEvent { name: m.name, label: m.label, id: m.target_id, sel: None, data: m.data, extra: Default::default() }),
                ),
            );
        }
    }
}

impl DcastDocument {
    /// Returns true if the document contains any console or network trace events.
    pub fn has_trace(&self) -> bool {
        self.events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::Log(_) | EventPayload::Net(_)))
    }

    /// Returns true if the document contains any audio tracks.
    pub fn has_audio(&self) -> bool {
        !self.audio.is_empty()
    }

    /// Recording duration: `meta.duration_ms` when set (it includes trailing idle time after
    /// the last event), else the last event's timestamp.
    pub fn computed_duration_ms(&self) -> u64 {
        if self.meta.duration_ms > 0 {
            return self.meta.duration_ms;
        }
        self.events.last().map(|e| e.t).unwrap_or(0)
    }

    /// Where the timeline ends: its duration, and never before its last event.
    pub fn timeline_end(&self) -> u64 {
        self.computed_duration_ms().max(self.events.last().map_or(0, |e| e.t))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DcastMeta {
    #[serde(rename = "createdAt")]
    pub created_at: String,
    pub generator: String,
    pub title: String,
    pub url: String,
    pub viewport: Viewport,
    #[serde(rename = "colorScheme")]
    pub color_scheme: ColorScheme,
    #[serde(rename = "durationMs", deserialize_with = "de_u64_round")]
    pub duration_ms: u64,
    #[serde(default)]
    pub pages: Vec<PageEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<MarkerEntry>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    #[serde(deserialize_with = "de_u32_round")]
    pub w: u32,
    #[serde(deserialize_with = "de_u32_round")]
    pub h: u32,
    pub dpr: f64,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ColorScheme {
    #[default]
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageEntry {
    #[serde(deserialize_with = "de_u64_round")]
    pub t: u64,
    pub url: String,
    pub title: String,
    pub epoch: u32,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkerEntry {
    #[serde(deserialize_with = "de_u64_round")]
    pub t: u64,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(rename = "targetId", default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

/// Annotation kinds a writer may use. Readers keep unknown kinds (forward compatible).
pub const ANNOTATION_KINDS: &[&str] = &["note", "chapter", "callout"];

/// A data-only annotation on the timeline (`SCHEMA.md` §2). Players expose it; they never paint it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: String,
    #[serde(deserialize_with = "de_u64_round")]
    pub t: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_u64_round"
    )]
    pub dur: Option<u64>,
    /// `note` | `chapter` | `callout` (see [`ANNOTATION_KINDS`]).
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<AnnotationTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

/// What an annotation points at: a node id in the epoch active at `t`, and/or a CSS selector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AnnotationTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sel: Option<String>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetEntry {
    pub off: u64,
    pub len: u64,
    pub mime: String,
    #[serde(rename = "origUrl", default, skip_serializing_if = "Option::is_none")]
    pub orig_url: Option<String>,
    /// Content encoding of the stored bytes (`off`/`len` are of the stored bytes): absent =
    /// identity, `"gzip"` = gzip. The asset's hash is always of the raw (decoded) bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enc: Option<String>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scrollbars {
    Kind(ScrollbarKind),
    Gutter { gutter: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollbarKind {
    Hidden,
    Overlay,
}

/// The one content encoding besides identity.
pub const ENC_GZIP: &str = "gzip";

/// Assets stored and sent gzip-encoded: text-like ones and uncompressed fonts (TTF/OTF), by mime
/// (already-compressed formats, images, WOFF/WOFF2, media, stay identity).
pub fn compressible_mime(mime: &str) -> bool {
    let m = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    m.starts_with("text/")
        || m.ends_with("+xml")
        || m.ends_with("+json")
        || matches!(m.as_str(), "application/json" | "application/javascript" | "application/xml" | "application/wasm")
        // Uncompressed font files (platform fonts are packed as they are on disk, §3.3).
        || matches!(m.as_str(), "font/ttf" | "font/otf")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioTrack {
    pub id: String,
    pub asset: String,
    #[serde(rename = "startMs", deserialize_with = "de_u64_round")]
    pub start_ms: u64,
    #[serde(
        rename = "offsetMs",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_u64_round"
    )]
    pub offset_ms: Option<u64>,
    /// How long it plays on the timeline (ms); absent = to the end of its sound.
    #[serde(
        rename = "durMs",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_u64_round"
    )]
    pub dur_ms: Option<u64>,
    /// Playback rate (absent = 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<f64>,
    pub kind: AudioKind,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioKind {
    Mic,
    Tab,
    Narration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShadowMode {
    Open,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Namespace {
    Svg,
    Math,
}

/// Tuple-encoded DOM node matching `SCHEMA.md` §3 exactly.
#[derive(Debug, Clone, PartialEq)]
pub enum DomNode {
    /// `[id, "#d", name]`
    Doctype { id: u32, name: String },
    /// `[id, "#t", text]`
    Text { id: u32, text: String },
    /// `[id, "#c", text]`
    Comment { id: u32, text: String },
    /// `[id, "#s", mode, sheets?, children?]`
    ShadowRoot {
        id: u32,
        mode: ShadowMode,
        sheets: Vec<u32>,
        children: Vec<DomNode>,
    },
    /// `[id, "#f", frame]`
    Frame {
        id: u32,
        frame: Box<FrameSnapshot>,
    },
    /// `[id, tag, attrs?, children?, ns?]`
    Element {
        id: u32,
        tag: String,
        attrs: BTreeMap<String, String>,
        children: Vec<DomNode>,
        ns: Option<Namespace>,
    },
}

impl DomNode {
    pub fn id(&self) -> u32 {
        match self {
            DomNode::Doctype { id, .. }
            | DomNode::Text { id, .. }
            | DomNode::Comment { id, .. }
            | DomNode::ShadowRoot { id, .. }
            | DomNode::Frame { id, .. }
            | DomNode::Element { id, .. } => *id,
        }
    }

    pub fn set_id(&mut self, new_id: u32) {
        match self {
            DomNode::Doctype { id, .. }
            | DomNode::Text { id, .. }
            | DomNode::Comment { id, .. }
            | DomNode::ShadowRoot { id, .. }
            | DomNode::Frame { id, .. }
            | DomNode::Element { id, .. } => *id = new_id,
        }
    }

    pub fn element(id: u32, tag: impl Into<String>) -> Self {
        DomNode::Element {
            id,
            tag: tag.into(),
            attrs: BTreeMap::new(),
            children: Vec::new(),
            ns: None,
        }
    }

    pub fn text(id: u32, text: impl Into<String>) -> Self {
        DomNode::Text {
            id,
            text: text.into(),
        }
    }

    pub fn children_mut(&mut self) -> Option<&mut Vec<DomNode>> {
        match self {
            DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } => {
                Some(children)
            }
            _ => None,
        }
    }

    pub fn children(&self) -> Option<&[DomNode]> {
        match self {
            DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } => {
                Some(children)
            }
            _ => None,
        }
    }
}

impl Serialize for DomNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            DomNode::Doctype { id, name } => {
                let mut seq = serializer.serialize_seq(Some(3))?;
                seq.serialize_element(id)?;
                seq.serialize_element("#d")?;
                seq.serialize_element(name)?;
                seq.end()
            }
            DomNode::Text { id, text } => {
                let mut seq = serializer.serialize_seq(Some(3))?;
                seq.serialize_element(id)?;
                seq.serialize_element("#t")?;
                seq.serialize_element(text)?;
                seq.end()
            }
            DomNode::Comment { id, text } => {
                let mut seq = serializer.serialize_seq(Some(3))?;
                seq.serialize_element(id)?;
                seq.serialize_element("#c")?;
                seq.serialize_element(text)?;
                seq.end()
            }
            DomNode::ShadowRoot {
                id,
                mode,
                sheets,
                children,
            } => {
                let len = if !children.is_empty() {
                    5
                } else if !sheets.is_empty() {
                    4
                } else {
                    3
                };
                let mut seq = serializer.serialize_seq(Some(len))?;
                seq.serialize_element(id)?;
                seq.serialize_element("#s")?;
                seq.serialize_element(mode)?;
                if len >= 4 {
                    seq.serialize_element(sheets)?;
                }
                if len >= 5 {
                    seq.serialize_element(children)?;
                }
                seq.end()
            }
            DomNode::Frame { id, frame } => {
                let mut seq = serializer.serialize_seq(Some(3))?;
                seq.serialize_element(id)?;
                seq.serialize_element("#f")?;
                seq.serialize_element(frame)?;
                seq.end()
            }
            DomNode::Element {
                id,
                tag,
                attrs,
                children,
                ns,
            } => {
                let len = if ns.is_some() {
                    5
                } else if !children.is_empty() {
                    4
                } else if !attrs.is_empty() {
                    3
                } else {
                    2
                };
                let mut seq = serializer.serialize_seq(Some(len))?;
                seq.serialize_element(id)?;
                seq.serialize_element(tag)?;
                if len >= 3 {
                    seq.serialize_element(attrs)?;
                }
                if len >= 4 {
                    seq.serialize_element(children)?;
                }
                if len >= 5 {
                    seq.serialize_element(ns)?;
                }
                seq.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for DomNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // A tree is read one level per call. Natively the stack grows here whatever drives the
        // read (a flattened frame replays its fields from a buffer, outside `serde_stacker`).
        #[cfg(not(target_arch = "wasm32"))]
        return stacker::maybe_grow(256 * 1024, 2 * 1024 * 1024, || Self::deserialize_level(deserializer));
        #[cfg(target_arch = "wasm32")]
        Self::deserialize_level(deserializer)
    }
}

impl DomNode {
    fn deserialize_level<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DomNodeVisitor;
        impl<'de> Visitor<'de> for DomNodeVisitor {
            type Value = DomNode;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a DomNode tuple array")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<DomNode, A::Error> {
                let id: u32 = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let tag: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;

                match tag.as_str() {
                    "#d" => {
                        let name: String = seq
                            .next_element()?
                            .ok_or_else(|| de::Error::invalid_length(2, &self))?;
                        Ok(DomNode::Doctype { id, name })
                    }
                    "#t" => {
                        let text: String = seq
                            .next_element()?
                            .ok_or_else(|| de::Error::invalid_length(2, &self))?;
                        Ok(DomNode::Text { id, text })
                    }
                    "#c" => {
                        let text: String = seq
                            .next_element()?
                            .ok_or_else(|| de::Error::invalid_length(2, &self))?;
                        Ok(DomNode::Comment { id, text })
                    }
                    "#s" => {
                        let mode: ShadowMode = seq
                            .next_element()?
                            .ok_or_else(|| de::Error::invalid_length(2, &self))?;
                        let sheets: Vec<u32> = seq
                            .next_element::<Option<Vec<u32>>>()?
                            .flatten()
                            .unwrap_or_default();
                        let children: Vec<DomNode> = seq
                            .next_element::<Option<Vec<DomNode>>>()?
                            .flatten()
                            .unwrap_or_default();
                        Ok(DomNode::ShadowRoot {
                            id,
                            mode,
                            sheets,
                            children,
                        })
                    }
                    "#f" => {
                        let frame: FrameSnapshot = seq
                            .next_element()?
                            .ok_or_else(|| de::Error::invalid_length(2, &self))?;
                        Ok(DomNode::Frame {
                            id,
                            frame: Box::new(frame),
                        })
                    }
                    _ => {
                        let attrs: BTreeMap<String, String> = seq
                            .next_element::<Option<BTreeMap<String, String>>>()?
                            .flatten()
                            .unwrap_or_default();
                        let children: Vec<DomNode> = seq
                            .next_element::<Option<Vec<DomNode>>>()?
                            .flatten()
                            .unwrap_or_default();
                        let ns: Option<Namespace> =
                            seq.next_element::<Option<Namespace>>()?.flatten();
                        Ok(DomNode::Element {
                            id,
                            tag,
                            attrs,
                            children,
                            ns,
                        })
                    }
                }
            }
        }
        deserializer.deserialize_seq(DomNodeVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StyleSheetRecord {
    pub id: u32,
    pub css: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted: Option<bool>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputState {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub val: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chk: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sel: Option<usize>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopLayerState {
    pub id: u32,
    pub kind: TopLayerKind,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TopLayerKind {
    #[serde(rename = "dialog-modal")]
    DialogModal,
    #[serde(rename = "popover")]
    Popover,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameSnapshot {
    pub url: String,
    pub title: String,
    pub vp: Viewport,
    #[serde(rename = "colorScheme", default, skip_serializing_if = "Option::is_none")]
    pub color_scheme: Option<ColorScheme>,
    #[serde(default)]
    pub scroll: [f64; 2],
    #[serde(default)]
    pub sheets: Vec<StyleSheetRecord>,
    #[serde(
        rename = "adoptedSheets",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub adopted_sheets: Vec<u32>,
    pub tree: DomNode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<InputState>,
    #[serde(rename = "topLayer", default, skip_serializing_if = "Vec::is_empty")]
    pub top_layer: Vec<TopLayerState>,
    /// Width in CSS px of the vertical scrollbar gutter the recorded layout reserved (0 = none,
    /// e.g. overlay or hidden scrollbars). Replays reproduce it so the layout width matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrollbar: Option<u32>,
    /// The recorded browser's scrollbars, for every scroller (a scrollbar narrows its
    /// scroller's content): `"hidden"` (the browser drew none whatever the page's scrollbar
    /// styles, e.g. headless Chrome), `"overlay"` (none in the layout unless the page styles
    /// them), or `{gutter: N}` (classic, N px).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrollbars: Option<Scrollbars>,
    /// Elements whose content is pixels, not DOM (canvas, video without a fetchable source):
    /// targets for pixel-region capture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opaque: Vec<u32>,
    /// Layout box size `[id, w, h]` (CSS px, border box) of every `content-visibility: auto`
    /// element, as the engine laid it out. While its content is skipped, such an element's size is
    /// what it last rendered at (or its placeholder): engine state no DOM carries. Replays reserve it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sizes: Vec<(u32, f64, f64)>,
    /// CSS animations running in this document's tree, from the engine: `[id, name, start, rate]`,
    /// `name` the animation name, `start`
    /// its start in recording ms, `rate` its playback rate; rate 0 = paused, `start` then its current
    /// time (ms). A replay times each one from this, never from when it happened to start there.
    /// Only animations on the document timeline: a scroll- or view-driven one has no time (its
    /// progress is its scroller's recorded offset).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anims: Vec<(u32, String, f64, f64)>,
    /// CSS transitions running in this document's tree (see [`Transition`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trans: Vec<Transition>,
    /// The computed box styles of each `<video>` (`[id, css]`, `prop:value;...`), from the engine.
    /// A replay presents a video as an image (no engine's media controls can show in a document
    /// that runs no script), which the page's `video` rules don't match: it carries these instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vstyle: Vec<(u32, String)>,
    /// The recorded browser's platform fonts for this document (SCHEMA.md §3.3): `@font-face`
    /// rules mapping the family names the page's text resolved through the platform (generic
    /// keywords as `"dc-<generic>"`) to the font files the engine used, as packed assets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fonts: Option<String>,
    /// The web font families (sorted) loaded in the recorded page, frames of its origin included:
    /// a replay without one of them is not what was on screen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub webfonts: Vec<String>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

/// A CSS transition as the engine ran it: it starts from the style before a change, which a
/// replay that seeks never had, so its values and timing are recorded and the replay runs it as a
/// Web Animation positioned at `t`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    /// Element.
    pub id: u32,
    /// Property, as Web Animations keyframes name it (e.g. `backgroundColor`).
    pub p: String,
    /// Start, recording ms.
    pub t: f64,
    /// Duration and delay, ms.
    pub d: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub delay: f64,
    /// Timing function.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub e: String,
    /// From and to values (computed).
    pub from: String,
    pub to: String,
    /// The stretch of the timeline `[from, to)` this record is for (absent = all of the
    /// transition): an edit that changes time in the middle of one leaves a record per stretch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<[f64; 2]>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// A single timeline event serialized as `[t_ms, code, payload]`.
#[derive(Debug, Clone, PartialEq)]
pub struct DcastEvent {
    pub t: u64,
    pub payload: EventPayload,
}

impl DcastEvent {
    pub fn new(t: u64, payload: EventPayload) -> Self {
        Self { t, payload }
    }

    pub fn code(&self) -> &str {
        self.payload.code()
    }
}

impl Serialize for DcastEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(3))?;
        seq.serialize_element(&self.t)?;
        seq.serialize_element(self.payload.code())?;
        match &self.payload {
            EventPayload::Kf(p) => seq.serialize_element(p)?,
            EventPayload::Mut(p) => seq.serialize_element(p)?,
            EventPayload::Css(p) => seq.serialize_element(p)?,
            EventPayload::Inp(p) => seq.serialize_element(p)?,
            EventPayload::Scr(p) => seq.serialize_element(p)?,
            EventPayload::Ptr(p) => seq.serialize_element(p)?,
            EventPayload::Sel(p) => seq.serialize_element(p)?,
            EventPayload::Vp(p) => seq.serialize_element(p)?,
            EventPayload::Can(p) => seq.serialize_element(p)?,
            EventPayload::Tile(p) => seq.serialize_element(p)?,
            EventPayload::Media(p) => seq.serialize_element(p)?,
            EventPayload::Aud(p) => seq.serialize_element(p)?,
            EventPayload::Nav(p) => seq.serialize_element(p)?,
            EventPayload::Log(p) => seq.serialize_element(p)?,
            EventPayload::Net(p) => seq.serialize_element(p)?,
            EventPayload::Mark(p) => seq.serialize_element(p)?,
            EventPayload::Unknown(p) => seq.serialize_element(&p.raw)?,
        }
        seq.end()
    }
}

/// An event payload from its parsed JSON. Natively on a growable stack, as the document's parse
/// (`codec::parse_document`): a keyframe's tree needs over 2 KB of stack per DOM level here.
fn payload<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> Result<T, serde_json::Error> {
    #[cfg(not(target_arch = "wasm32"))]
    return T::deserialize(serde_stacker::Deserializer::new(v));
    #[cfg(target_arch = "wasm32")]
    serde_json::from_value(v)
}

impl<'de> Deserialize<'de> for DcastEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EventVisitor;
        impl<'de> Visitor<'de> for EventVisitor {
            type Value = DcastEvent;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a 3-element event tuple [t_ms, code, payload]")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<DcastEvent, A::Error> {
                let t_num: serde_json::Number = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let t = if let Some(u) = t_num.as_u64() {
                    u
                } else if let Some(f) = t_num.as_f64() {
                    if f.is_finite() && f > 0.0 {
                        f.round() as u64
                    } else {
                        0
                    }
                } else {
                    0
                };
                let code: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;
                let payload_val: serde_json::Value = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(2, &self))?;

                let payload = match code.as_str() {
                    "kf" => EventPayload::Kf(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "mut" => EventPayload::Mut(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "css" => EventPayload::Css(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "inp" => EventPayload::Inp(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "scr" => EventPayload::Scr(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "ptr" => EventPayload::Ptr(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "sel" => EventPayload::Sel(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "vp" => EventPayload::Vp(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "can" => EventPayload::Can(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "tile" => EventPayload::Tile(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "media" => EventPayload::Media(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "aud" => EventPayload::Aud(
                        serde_json::from_value(payload_val).map_err(de::Error::custom)?,
                    ),
                    "nav" => EventPayload::Nav(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "log" => EventPayload::Log(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "net" => EventPayload::Net(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    "mark" => EventPayload::Mark(
                        payload(payload_val).map_err(de::Error::custom)?,
                    ),
                    // A newer writer's event: kept as written (SCHEMA.md §4.3).
                    _ => EventPayload::Unknown(UnknownEvent { code, raw: payload_val }),
                };
                Ok(DcastEvent { t, payload })
            }
        }
        deserializer.deserialize_seq(EventVisitor)
    }
}

/// The 16 `.dcast` v1 event payload variants, and events of codes this version does not know.
#[derive(Debug, Clone, PartialEq)]
pub enum EventPayload {
    Kf(KfEvent),
    Mut(MutEvent),
    Css(CssEvent),
    Inp(InpEvent),
    Scr(ScrEvent),
    Ptr(PtrEvent),
    Sel(SelEvent),
    Vp(VpEvent),
    Can(CanEvent),
    Tile(TileEvent),
    Media(MediaEvent),
    Aud(AudEvent),
    Nav(NavEvent),
    Log(LogEvent),
    Net(NetEvent),
    Mark(MarkEvent),
    /// An event code this version does not know: skipped by players and state readers, and
    /// written back unchanged by every rewrite (SCHEMA.md §4.3).
    Unknown(UnknownEvent),
}

/// An event of a code this version does not know, as written.
#[derive(Debug, Clone, PartialEq)]
pub struct UnknownEvent {
    pub code: String,
    pub raw: serde_json::Value,
}

impl EventPayload {
    pub fn code(&self) -> &str {
        match self {
            EventPayload::Kf(_) => "kf",
            EventPayload::Mut(_) => "mut",
            EventPayload::Css(_) => "css",
            EventPayload::Inp(_) => "inp",
            EventPayload::Scr(_) => "scr",
            EventPayload::Ptr(_) => "ptr",
            EventPayload::Sel(_) => "sel",
            EventPayload::Vp(_) => "vp",
            EventPayload::Can(_) => "can",
            EventPayload::Tile(_) => "tile",
            EventPayload::Media(_) => "media",
            EventPayload::Aud(_) => "aud",
            EventPayload::Nav(_) => "nav",
            EventPayload::Log(_) => "log",
            EventPayload::Net(_) => "net",
            EventPayload::Mark(_) => "mark",
            EventPayload::Unknown(u) => &u.code,
        }
    }

    pub fn epoch(&self) -> Option<u32> {
        match self {
            EventPayload::Kf(e) => Some(e.epoch),
            EventPayload::Mut(e) => Some(e.epoch),
            EventPayload::Css(e) => Some(e.epoch),
            EventPayload::Inp(e) => Some(e.epoch),
            EventPayload::Scr(e) => Some(e.epoch),
            EventPayload::Ptr(e) => Some(e.epoch),
            EventPayload::Sel(e) => Some(e.epoch),
            EventPayload::Can(e) => Some(e.epoch),
            EventPayload::Tile(e) => Some(e.epoch),
            EventPayload::Media(e) => Some(e.epoch),
            EventPayload::Nav(e) => Some(e.epoch),
            EventPayload::Vp(_)
            | EventPayload::Aud(_)
            | EventPayload::Log(_)
            | EventPayload::Net(_)
            | EventPayload::Mark(_)
            | EventPayload::Unknown(_) => None,
        }
    }

    pub fn epoch_mut(&mut self) -> Option<&mut u32> {
        match self {
            EventPayload::Kf(e) => Some(&mut e.epoch),
            EventPayload::Mut(e) => Some(&mut e.epoch),
            EventPayload::Css(e) => Some(&mut e.epoch),
            EventPayload::Inp(e) => Some(&mut e.epoch),
            EventPayload::Scr(e) => Some(&mut e.epoch),
            EventPayload::Ptr(e) => Some(&mut e.epoch),
            EventPayload::Sel(e) => Some(&mut e.epoch),
            EventPayload::Can(e) => Some(&mut e.epoch),
            EventPayload::Tile(e) => Some(&mut e.epoch),
            EventPayload::Media(e) => Some(&mut e.epoch),
            EventPayload::Nav(e) => Some(&mut e.epoch),
            EventPayload::Vp(_)
            | EventPayload::Aud(_)
            | EventPayload::Log(_)
            | EventPayload::Net(_)
            | EventPayload::Mark(_)
            | EventPayload::Unknown(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KfEvent {
    pub epoch: u32,
    pub frame: FrameSnapshot,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MutAdd {
    pub p: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<u32>,
    pub n: DomNode,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

/// One changed `anims` entry: `(element id, animation name, Some((start, rate)) | None)`.
pub type AnimChange = (u32, String, Option<(f64, f64)>);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MutEvent {
    pub epoch: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<MutAdd>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rem: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub txt: Vec<(u32, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attr: Vec<(u32, String, Option<String>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<Vec<TopLayerState>>,
    /// Changed `sizes` (see `FrameSnapshot::sizes`): `[id, [w, h]]`, or `[id, null]` once the
    /// element is no longer `content-visibility: auto`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub size: Vec<(u32, Option<(f64, f64)>)>,
    /// Changed `anims` (see `FrameSnapshot::anims`): `[id, name, [start, rate]]`, or
    /// `[id, name, null]` once it no longer runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anim: Vec<AnimChange>,
    /// Transitions that started (see [`Transition`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tr: Vec<Transition>,
    /// Changed `vstyle` entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vstyle: Vec<(u32, String)>,
    /// The frame's `fonts`, restated whole when the page's text used a platform font it did not
    /// map yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fonts: Option<String>,
    /// The same for nested frames: `[id, fonts]`, by the frame's `#f` node (at any depth).
    #[serde(default, rename = "frameFonts", skip_serializing_if = "Vec::is_empty")]
    pub frame_fonts: Vec<(u32, String)>,
    /// The frame's `webfonts`, restated whole when they change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webfonts: Option<Vec<String>>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

impl MutEvent {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty()
            && self.rem.is_empty()
            && self.txt.is_empty()
            && self.attr.is_empty()
            && self.top.is_none()
            && self.size.is_empty()
            && self.anim.is_empty()
            && self.tr.is_empty()
            && self.vstyle.is_empty()
            && self.fonts.is_none()
            && self.frame_fonts.is_empty()
            && self.webfonts.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CssOp {
    Add,
    Replace,
    Insert,
    Delete,
    Adopted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CssEvent {
    pub epoch: u32,
    pub op: CssOp,
    #[serde(rename = "sheetId", default, skip_serializing_if = "Option::is_none")]
    pub sheet_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub css: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idx: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(rename = "ownerId", default, skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<u32>,
    #[serde(rename = "sheetIds", default, skip_serializing_if = "Option::is_none")]
    pub sheet_ids: Option<Vec<u32>>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InpEvent {
    pub epoch: u32,
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub val: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chk: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sel: Option<usize>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScrEvent {
    pub epoch: u32,
    pub id: u32,
    pub x: f64,
    pub y: f64,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PtrKind {
    #[serde(rename = "m")]
    Move,
    #[serde(rename = "d")]
    Down,
    #[serde(rename = "u")]
    Up,
    #[serde(rename = "c")]
    Click,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PtrEvent {
    pub epoch: u32,
    pub k: PtrKind,
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hover: Option<Vec<u32>>,
    /// The focused element; `Some(0)` (the document) = nothing focused. `None` leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<u32>,
    /// The focused element matches `:focus-visible` (keyboard focus ring); absent = not visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fv: Option<bool>,
    /// Pointer position inside the target `id`'s border box as a fraction (0..1) of its
    /// width, so players can re-derive the cursor when edits reflow the layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx: Option<f64>,
    /// Like `tx`, for the height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<f64>,
    /// Semantic locator of the target (clicks), for describing and re-finding it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loc: Option<Locator>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

/// Semantic locator of an action target: accessibility role and name (from the engine's
/// accessibility tree), plus optional label/text/test id and a short unique CSS path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Locator {
    pub role: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(rename = "testId", default, skip_serializing_if = "Option::is_none")]
    pub test_id: Option<String>,
    pub css: String,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelEvent {
    pub epoch: u32,
    #[serde(rename = "aId")]
    pub a_id: u32,
    #[serde(rename = "aOff")]
    pub a_off: usize,
    #[serde(rename = "fId")]
    pub f_id: u32,
    #[serde(rename = "fOff")]
    pub f_off: usize,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VpEvent {
    #[serde(deserialize_with = "de_u32_round")]
    pub w: u32,
    #[serde(deserialize_with = "de_u32_round")]
    pub h: u32,
    pub dpr: f64,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanEvent {
    pub epoch: u32,
    pub id: u32,
    pub asset: String,
    #[serde(deserialize_with = "de_u32_round")]
    pub w: u32,
    #[serde(deserialize_with = "de_u32_round")]
    pub h: u32,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

/// One frame of an element's pixel tile: the element's content box as rendered by the engine
/// (device px), encoded as one access unit of a video track per `(epoch, id)`. Only elements
/// whose truth is pixels get tiles (`FrameSnapshot::opaque`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TileEvent {
    pub epoch: u32,
    pub id: u32,
    /// Coded frame size in device px (constant from one `key` frame to the next).
    #[serde(deserialize_with = "de_u32_round")]
    pub w: u32,
    #[serde(deserialize_with = "de_u32_round")]
    pub h: u32,
    /// Content box `[w, h]` in CSS px the frame covers (on `key` frames).
    #[serde(rename = "box", default, skip_serializing_if = "Option::is_none")]
    pub css_box: Option<[f64; 2]>,
    /// Asset holding the encoded access unit (absent for `drm`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a: Option<String>,
    /// Independently decodable frame (decoding of the track restarts here).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub key: bool,
    /// WebCodecs codec string, on `key` frames (e.g. `"vp09.00.21.08.01.06.06.06.00"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    /// Protected (EME) media: pixels cannot be captured; players show a placeholder.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drm: bool,
    /// The element is a video playing its own sound: players show its frames on the sound's
    /// clock (`aud`). Other tiles (canvas, WebGL, silent video) show as soon as decoded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub snd: bool,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

/// A run of the page's sound as the browser played it (all tabs' output, not one element's):
/// `d` ms of audio starting at the event's `t`, coded as packets of `f` ms each. The asset `a`
/// holds the packets, each prefixed with its length (u16 little-endian). Players decode with
/// WebCodecs `AudioDecoder` (`codec`, `sr`, `ch`) and play the runs back to back on one clock
/// with the pixel tiles, which carry `t` of the same timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudEvent {
    pub a: String,
    /// WebCodecs codec string (`"opus"`).
    pub codec: String,
    /// Sample rate (Hz) and channel count.
    pub sr: u32,
    pub ch: u32,
    /// Duration of the run, and of each packet (ms).
    pub d: u32,
    pub f: u32,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Play,
    Pause,
    Seeked,
    Rate,
    Vol,
    Ended,
    Time,
}

/// Full playback state of a `<video>`/`<audio>` element whose bytes are in the pack; `k` is
/// only the reason it was sampled. The state at any instant is the latest event's state,
/// advanced by `(t' - t) * r` while playing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaEvent {
    pub epoch: u32,
    pub id: u32,
    pub k: MediaKind,
    /// `currentTime` in seconds.
    pub ct: f64,
    /// `paused`.
    pub p: bool,
    /// `playbackRate`.
    #[serde(default = "one")]
    pub r: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vol: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NavKind {
    Load,
    Spa,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavEvent {
    pub epoch: u32,
    pub url: String,
    pub title: String,
    pub kind: NavKind,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Log,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEvent {
    pub lvl: LogLevel,
    pub text: String,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetEvent {
    pub method: String,
    pub url: String,
    pub status: u16,
    #[serde(rename = "durMs", deserialize_with = "de_u64_round")]
    pub dur_ms: u64,
    #[serde(
        rename = "reqBytes",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_u64_round"
    )]
    pub req_bytes: Option<u64>,
    #[serde(
        rename = "resBytes",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_u64_round"
    )]
    pub res_bytes: Option<u64>,
    #[serde(rename = "reqBody", default, skip_serializing_if = "Option::is_none")]
    pub req_body: Option<String>,
    #[serde(rename = "resBody", default, skip_serializing_if = "Option::is_none")]
    pub res_body: Option<String>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkEvent {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// Fields this version does not know, kept as written (SCHEMA.md §4.3).
    #[serde(flatten, skip_serializing_if = "Extra::is_empty")]
    pub extra: Extra,
}
