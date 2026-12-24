//! Time surgery: the one place where a document's times change (SCHEMA.md §2.1).
//!
//! Every operation that moves time (trim, cut, idle compression, speed, concat) is a [`TimeMap`],
//! and [`retime`] puts every time value of the document through it. The structs that carry times
//! are taken apart field by field there, so a new field does not compile until it has its rule.
//!
//! Two kinds of time value:
//! - a **position** (an event's `t`, a page, marker or annotation, an audio track's start) maps to
//!   where its instant went;
//! - a **clock** (a running animation, transition, media element or audio track) must show at every
//!   kept instant what it showed there before. It is a line through time, so it maps to one line
//!   per stretch of timeline kept at one speed, stated where that stretch begins.

use crate::annotate::retime_annotations;
use crate::schema::{
    AnimChange, AudioTrack, CanEvent, DcastDocument, DcastEvent, DcastMeta, DomNode, EventPayload, FrameSnapshot, KfEvent,
    MediaEvent, MediaKind, MutEvent, PtrEvent, PtrKind, ScrEvent, Transition,
};
use crate::state::{InvariantViolation, VirtualDom};
use std::collections::{BTreeMap, BTreeSet};

/// A stretch of the source timeline kept at one speed.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Segment {
    /// Source time (ms) it starts at, and ends before (the last segment's end is part of it).
    from: f64,
    to: f64,
    /// Where `from` lands.
    at: f64,
    /// Source ms per ms of the new timeline.
    speed: f64,
}

impl Segment {
    /// Source time `t` on this segment's line, also outside the segment.
    fn line(&self, t: f64) -> f64 {
        self.at + (t - self.from) / self.speed
    }
}

/// A monotonic map from a document's timeline to a new one: the stretches it keeps, in order,
/// joined end to end.
#[derive(Debug, Clone, PartialEq)]
pub struct TimeMap {
    segments: Vec<Segment>,
    /// What stood in a removed stretch (markers, annotations): dropped with it, or moved to the join.
    drop_removed: bool,
}

impl TimeMap {
    /// Keeps the stretches `(from, to, speed)`, in order, joined end to end from 0 on.
    fn new(kept: impl IntoIterator<Item = (f64, f64, f64)>, drop_removed: bool) -> Self {
        let mut segments: Vec<Segment> = Vec::new();
        for (from, to, speed) in kept.into_iter().filter(|(from, to, _)| to > from) {
            match segments.last_mut() {
                Some(last) if last.to == from && last.speed == speed => last.to = to,
                Some(last) => {
                    let at = last.line(last.to);
                    segments.push(Segment { from, to, at, speed });
                }
                None => segments.push(Segment { from, to, at: 0.0, speed }),
            }
        }
        Self { segments, drop_removed }
    }

    /// Keeps only `[start, end]`.
    pub fn trim(start: u64, end: u64) -> Self {
        Self::new([(start as f64, end as f64, 1.0)], true)
    }

    /// Removes each `[start, end)`; `ranges` are sorted and disjoint.
    pub fn cut(ranges: &[(u64, u64)]) -> Self {
        Self::without(ranges, f64::INFINITY, true)
    }

    /// Removes each `[start, end)` like [`cut`](Self::cut), from a timeline that ends at `end`, but
    /// keeps what stood there: it moves to the join.
    pub fn squeeze(ranges: &[(u64, u64)], end: u64) -> Self {
        Self::without(ranges, end as f64, false)
    }

    fn without(ranges: &[(u64, u64)], end: f64, drop_removed: bool) -> Self {
        let starts = std::iter::once(0.0).chain(ranges.iter().map(|r| r.1 as f64));
        let ends = ranges.iter().map(|r| r.0 as f64).chain([end]);
        Self::new(starts.zip(ends).map(|(from, to)| (from, to, 1.0)), drop_removed)
    }

    /// Plays `[from, to)` stretches at their speed; `kept` covers the whole timeline.
    pub fn speed(kept: impl IntoIterator<Item = (f64, f64, f64)>) -> Self {
        Self::new(kept, false)
    }

    /// Moves a timeline of `duration` ms to start at `by`.
    pub fn shift(by: u64, duration: u64) -> Self {
        // (A part without duration is an instant, still there.)
        Self { segments: vec![Segment { from: 0.0, to: duration as f64, at: by as f64, speed: 1.0 }], drop_removed: true }
    }

    /// The segment that keeps source time `t`.
    fn segment(&self, t: f64) -> Option<usize> {
        let i = self.segments.iter().rposition(|s| s.from <= t)?;
        let s = &self.segments[i];
        (t < s.to || (i + 1 == self.segments.len() && t == s.to)).then_some(i)
    }

    /// Where source time `t` went; a removed one is at the join.
    pub fn at(&self, t: u64) -> u64 {
        let t = t as f64;
        match self.segments.iter().rfind(|s| s.from <= t) {
            Some(s) => s.line(t.min(s.to)).round() as u64,
            None => self.segments.first().map_or(0, |s| s.at.round() as u64),
        }
    }

    /// Where a thing that stood at `t` goes: `None` when it was removed.
    fn place(&self, t: u64) -> Option<u64> {
        (!self.drop_removed || self.segment(t as f64).is_some()).then(|| self.at(t))
    }

    /// End of segment `i` for clocks: nothing follows the last one, so they run on.
    fn clocks_end(&self, i: usize) -> f64 {
        if i + 1 == self.segments.len() { f64::INFINITY } else { self.segments[i].to }
    }

    /// Whether a clock starting at `start` has started by the end of segment `i` (a later one is
    /// stated in the segment it starts in).
    fn starts_by(&self, i: usize, start: f64) -> bool {
        start < self.segments[i].to || (i + 1 == self.segments.len() && start == self.segments[i].to)
    }

    /// An animation's `(start, rate)` as it runs in segment `i`; `None` if it starts after it.
    fn animation(&self, i: usize, (start, rate): (f64, f64)) -> Option<(f64, f64)> {
        if rate == 0.0 {
            return Some((start, rate)); // Paused: `start` is its own current time, not one on the timeline.
        }
        let s = &self.segments[i];
        self.starts_by(i, start).then(|| (tidy(s.line(start)), tidy(rate * s.speed)))
    }

    /// A transition as it runs in each of `segments`: one record for each it is running in.
    fn transition(&self, segments: std::ops::RangeInclusive<usize>, tr: &Transition) -> Vec<Transition> {
        let Transition { id: _, p: _, t, d, delay, e: _, from: _, to: _, span, extra: _ } = tr;
        let [a, b] = span.unwrap_or([*t, t + delay + d]);
        segments
            .filter(|&i| self.starts_by(i, a))
            .filter_map(|i| {
                let s = &self.segments[i];
                let (lo, hi) = (a.max(s.from), b.min(self.clocks_end(i)));
                if hi <= lo {
                    return None;
                }
                // At a join: exactly where the events of the next segment begin.
                let edge = |t: f64| if t == s.from || t == s.to { s.line(t).round() } else { tidy(s.line(t)) };
                let span = (span.is_some() || lo > a || hi < b).then(|| [edge(lo), edge(hi)]);
                Some(Transition { t: tidy(s.line(*t)), d: tidy(d / s.speed), delay: tidy(delay / s.speed), span, ..tr.clone() })
            })
            .collect()
    }

    /// An audio track as it plays in each segment.
    fn track(&self, track: &AudioTrack) -> Vec<AudioTrack> {
        let AudioTrack { id, asset: _, start_ms, offset_ms, dur_ms, rate, gain: _, kind: _, extra: _ } = track;
        let (start, own_rate) = (*start_ms as f64, rate.unwrap_or(1.0));
        let end = dur_ms.map_or(f64::INFINITY, |d| start + d as f64);
        let mut out: Vec<AudioTrack> = Vec::new();
        for s in &self.segments {
            let (lo, hi) = (start.max(s.from), end.min(s.to));
            if hi <= lo {
                continue;
            }
            let offset = offset_ms.unwrap_or(0) + ((lo - start) * own_rate).round() as u64;
            let at = s.line(lo).round();
            let rate = tidy(own_rate * s.speed);
            out.push(AudioTrack {
                id: if out.is_empty() { id.clone() } else { format!("{id}~{}", out.len() + 1) },
                start_ms: at as u64,
                offset_ms: (offset > 0 || offset_ms.is_some()).then_some(offset),
                dur_ms: hi.is_finite().then(|| (s.line(hi).round() - at) as u64),
                rate: (rate != 1.0).then_some(rate),
                ..track.clone()
            });
        }
        out
    }

    /// A clock-bearing frame, and every frame nested in it.
    fn frame(&self, segments: std::ops::RangeInclusive<usize>, frame: &mut FrameSnapshot) {
        // No other field of a frame is a time.
        let FrameSnapshot {
            url: _, title: _, vp: _, color_scheme: _, scroll: _, sheets: _, adopted_sheets: _, tree, inputs: _, top_layer: _,
            scrollbar: _, scrollbars: _, opaque: _, sizes: _, anims, trans, vstyle: _, fonts: _, webfonts: _, extra: _,
        } = frame;
        anims.retain_mut(|(_, _, start, rate)| match self.animation(*segments.end(), (*start, *rate)) {
            Some(a) => {
                (*start, *rate) = a;
                true
            }
            None => false,
        });
        *trans = trans.iter().flat_map(|tr| self.transition(segments.clone(), tr)).collect();
        self.nested_frames(segments, tree);
    }

    fn nested_frames(&self, segments: std::ops::RangeInclusive<usize>, tree: &mut DomNode) {
        let mut todo = vec![tree];
        while let Some(n) = todo.pop() {
            match n {
                DomNode::Frame { frame, .. } => self.frame(segments.clone(), frame),
                n => todo.extend(n.children_mut().into_iter().flatten()),
            }
        }
    }

    /// A source event kept in segment `i`. Its transitions are stated for the segments from
    /// `first` on (a read learns of one a little after it started).
    fn event(&self, mut ev: DcastEvent, first: usize, i: usize) -> DcastEvent {
        let speed = self.segments[i].speed;
        let DcastEvent { t, payload } = &mut ev;
        *t = self.segments[i].line(*t as f64).round() as u64;
        match payload {
            EventPayload::Kf(KfEvent { epoch: _, frame, extra: _ }) => self.frame(first..=i, frame),
            EventPayload::Mut(MutEvent {
                epoch: _, add, rem: _, txt: _, attr: _, top: _, size: _, anim, tr, vstyle: _, fonts: _, frame_fonts: _,
                webfonts: _, extra: _,
            }) => {
                for a in add {
                    self.nested_frames(first..=i, &mut a.n);
                }
                anim.retain_mut(|(_, _, a)| match a.map(|a| self.animation(i, a)) {
                    Some(None) => false,
                    mapped => {
                        *a = mapped.flatten();
                        true
                    }
                });
                *tr = tr.iter().flat_map(|tr| self.transition(first..=i, tr)).collect();
            }
            // `ct` is a position in the media file, true at the event's instant.
            EventPayload::Media(MediaEvent { epoch: _, id: _, k: _, ct: _, p: _, r, vol: _, muted: _, extra: _ }) => *r = tidy(*r * speed),
            // Lengths that are not on the timeline: `aud.d`/`f` are of the coded sound (only live
            // streams have it; nothing edits those), `net.durMs` is what the request took.
            EventPayload::Aud(_) | EventPayload::Net(_) => {}
            // No time but the event's own.
            EventPayload::Css(_)
            | EventPayload::Inp(_)
            | EventPayload::Scr(_)
            | EventPayload::Ptr(_)
            | EventPayload::Sel(_)
            | EventPayload::Vp(_)
            | EventPayload::Can(_)
            | EventPayload::Tile(_)
            | EventPayload::Nav(_)
            | EventPayload::Log(_)
            | EventPayload::Mark(_)
            | EventPayload::Unknown(_) => {}
        }
        ev
    }
}

/// Microseconds are enough for any clock, and keep the JSON short.
fn tidy(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Moves a whole document through `map`: every position and every clock. Where the map joins two
/// stretches, the clocks that run on are stated again for the second one; where events were
/// removed before it, the whole state is (a keyframe and what SCHEMA.md §4 states after one).
pub fn retime(doc: &mut DcastDocument, map: &TimeMap) {
    let duration = doc.timeline_end();
    // (`v`, `assets` hold no time.)
    let DcastDocument { v: _, meta, assets: _, audio, events, annotations, extra: _ } = doc;
    let DcastMeta {
        created_at: _, generator: _, title: _, url: _, viewport: _, color_scheme: _, duration_ms, pages, markers, extra: _,
    } = meta;

    *events = retime_events(std::mem::take(events), map, duration);

    // The page a removed stretch ended on is the page the next one starts on.
    let starts: BTreeSet<u64> = pages.iter().map(|p| p.t).collect();
    let mut kept: Vec<crate::PageEntry> = Vec::new();
    for mut p in std::mem::take(pages) {
        let next = map.segments.iter().find(|s| s.from > p.t as f64);
        let t = match (map.place(p.t), next) {
            (Some(t), _) => t,
            (None, Some(s)) if !starts.contains(&(s.from as u64)) => map.at(p.t),
            _ => continue,
        };
        if map.place(p.t).is_none() && kept.last().is_some_and(|k| k.t == t) {
            kept.pop();
        }
        p.t = t;
        kept.push(p);
    }
    *pages = kept;
    markers.retain_mut(|m| map.place(m.t).map(|t| m.t = t).is_some());
    retime_annotations(annotations, |t| map.place(t).is_some(), |t| map.at(t));
    *audio = audio.iter().flat_map(|t| map.track(t)).collect();
    *duration_ms = map.at(duration);
}

fn retime_events(events: Vec<DcastEvent>, map: &TimeMap, duration: u64) -> Vec<DcastEvent> {
    // Times with a keyframe of their own: it states everything.
    let keyframes: BTreeSet<u64> = events.iter().filter(|e| matches!(e.payload, EventPayload::Kf(_))).map(|e| e.t).collect();
    let joins = map.segments.len() > 1 || map.segments.first().is_some_and(|s| s.from > 0.0);
    let mut state = Running::default();
    let mut removed: Vec<DcastEvent> = Vec::new();
    let mut out = Vec::with_capacity(events.len());
    let mut next = 0;
    let join = |i: usize, state: &Running, removed: &mut Vec<DcastEvent>, out: &mut Vec<DcastEvent>| {
        let from = map.segments[i].from;
        // A transition only read about in the removed stretch may have started before it.
        if i > 0 {
            for ev in removed.iter() {
                if let EventPayload::Mut(m) = &ev.payload {
                    let tr: Vec<Transition> = m.tr.iter().flat_map(|tr| map.transition(0..=i - 1, tr)).collect();
                    if !tr.is_empty() {
                        let t = map.segments[i].at.round() as u64;
                        out.push(DcastEvent::new(t, EventPayload::Mut(MutEvent { epoch: m.epoch, tr, ..Default::default() })));
                    }
                }
            }
        }
        if from > 0.0 && !keyframes.contains(&(from as u64)) {
            let stated = if removed.is_empty() { state.clocks(from as u64) } else { state.all(from as u64) };
            out.extend(stated.into_iter().map(|ev| map.event(ev, i, i)).filter(|ev| !matches!(&ev.payload, EventPayload::Mut(m) if m.is_empty())));
        }
        removed.clear();
    };
    for ev in events {
        while next < map.segments.len() && map.segments[next].from <= ev.t as f64 {
            join(next, &state, &mut removed, &mut out);
            next += 1;
        }
        if joins {
            state.apply(&ev);
        }
        match map.segment(ev.t as f64) {
            Some(i) => out.push(map.event(ev, 0, i)),
            None => removed.push(ev),
        }
    }
    while next < map.segments.len() && map.segments[next].from < duration as f64 {
        join(next, &state, &mut removed, &mut out);
        next += 1;
    }
    out
}

/// The state of a document as its events are walked, in source time.
#[derive(Default)]
struct Running {
    dom: Option<VirtualDom>,
    /// Of the current epoch: each pixel tile's decode chain (its last key frame on; a delta frame
    /// alone is undecodable), each media element's last state, the pointer.
    tiles: BTreeMap<u32, Vec<DcastEvent>>,
    media: BTreeMap<u32, (u64, MediaEvent)>,
    ptr: Option<PtrEvent>,
}

impl Running {
    fn apply(&mut self, ev: &DcastEvent) {
        if let EventPayload::Kf(kf) = &ev.payload
            && self.dom.as_ref().is_none_or(|d| d.epoch != kf.epoch)
        {
            self.tiles.clear();
            self.media.clear();
            self.ptr = None;
        }
        if let Some(dom) = &mut self.dom {
            dom.apply_event(ev);
        } else if let EventPayload::Kf(kf) = &ev.payload {
            self.dom = Some(VirtualDom::from_frame(kf.epoch, &kf.frame));
        }
        match &ev.payload {
            EventPayload::Tile(t) => {
                let chain = self.tiles.entry(t.id).or_default();
                if t.key {
                    chain.clear();
                }
                if t.key || !chain.is_empty() {
                    chain.push(ev.clone());
                }
            }
            EventPayload::Media(m) => {
                self.media.insert(m.id, (ev.t, m.clone()));
            }
            EventPayload::Ptr(p) => {
                let was = self.ptr.take().filter(|w| w.epoch == p.epoch);
                let (hover, focus, fv, down) = was.map_or((None, None, None, false), |w| (w.hover, w.focus, w.fv, w.k == PtrKind::Down));
                let down = match p.k {
                    PtrKind::Down => true,
                    PtrKind::Up => false,
                    _ => down,
                };
                self.ptr = Some(PtrEvent {
                    k: if down { PtrKind::Down } else { PtrKind::Move },
                    hover: p.hover.clone().or(hover),
                    focus: p.focus.or(focus),
                    fv: if p.focus.is_some() { p.fv } else { fv },
                    sel: None,
                    label: None,
                    loc: None,
                    extra: Default::default(),
                    ..p.clone()
                });
            }
            _ => {}
        }
    }

    /// The clocks running at `t`, as events at `t`.
    fn clocks(&self, t: u64) -> Vec<DcastEvent> {
        let Some(dom) = &self.dom else { return Vec::new() };
        let anim: Vec<AnimChange> = dom
            .anims
            .iter()
            .filter(|((id, _), (_, rate))| *rate != 0.0 && dom.nodes.contains_key(id))
            .map(|((id, name), a)| (*id, name.clone(), Some(*a)))
            .collect();
        let tr = dom.trans.values().filter(|tr| dom.nodes.contains_key(&tr.id)).cloned().collect();
        let mut out = vec![DcastEvent::new(t, EventPayload::Mut(MutEvent { epoch: dom.epoch, anim, tr, ..Default::default() }))];
        out.extend(self.media_at(t, false));
        out
    }

    /// The whole state at `t`, as events at `t`: a keyframe and the state outside its tree.
    fn all(&self, t: u64) -> Vec<DcastEvent> {
        let Some(dom) = &self.dom else { return Vec::new() };
        let epoch = dom.epoch;
        let frame = dom.to_frame_snapshot();
        let mut ids = BTreeSet::new();
        let mut todo = vec![&frame.tree];
        while let Some(n) = todo.pop() {
            ids.insert(n.id());
            match n {
                DomNode::Frame { frame, .. } => todo.push(&frame.tree),
                n => todo.extend(n.children().into_iter().flatten()),
            }
        }
        let mut out = vec![EventPayload::Kf(KfEvent { epoch, frame, extra: Default::default() })];
        out.extend(
            dom.scroll_map
                .iter()
                .filter(|(id, _)| ids.contains(*id) && **id != 0)
                .map(|(&id, &(x, y))| EventPayload::Scr(ScrEvent { epoch, id, x, y, extra: Default::default() })),
        );
        out.extend(dom.canvas_assets.iter().filter(|(id, _)| ids.contains(*id)).map(|(&id, (asset, w, h))| {
            EventPayload::Can(CanEvent { epoch, id, asset: asset.clone(), w: *w, h: *h, extra: Default::default() })
        }));
        out.extend(self.ptr.iter().filter(|p| p.epoch == epoch).cloned().map(EventPayload::Ptr));
        let tiles = self.tiles.values().flatten().filter(|e| e.payload.epoch() == Some(epoch)).map(|e| e.payload.clone());
        let mut out: Vec<DcastEvent> = out.into_iter().map(|p| DcastEvent::new(t, p)).collect();
        out.extend(self.media_at(t, true));
        out.extend(tiles.map(|p| DcastEvent::new(t, p)));
        out
    }

    /// Each media element's state, advanced to `t`; `paused`: also of those standing still.
    fn media_at(&self, t: u64, paused: bool) -> Vec<DcastEvent> {
        self.media
            .values()
            .filter_map(|(since, m)| {
                let still = m.p || m.k == MediaKind::Ended;
                if still {
                    return paused.then(|| DcastEvent::new(t, EventPayload::Media(m.clone())));
                }
                let ct = m.ct + t.saturating_sub(*since) as f64 / 1000.0 * m.r;
                Some(DcastEvent::new(t, EventPayload::Media(MediaEvent { ct, k: MediaKind::Time, ..m.clone() })))
            })
            .collect()
    }
}

/// Checks that the document's times agree with each other (SCHEMA.md §2.1). One violation per
/// kind, with how many there are and the worst: an edit that forgets a field breaks it everywhere.
///
/// A state read is stamped when it starts and may report a clock that started while it ran, or
/// (reports race the next read) during the next one: so a clock starts no later than the second
/// state event after the one that reports it. That is an order, so it holds at any speed.
pub fn verify_times(doc: &DcastDocument) -> Vec<InvariantViolation> {
    let end = doc.timeline_end();
    // Times of the state reads, each once.
    let mut reads: Vec<u64> =
        doc.events.iter().filter(|e| matches!(e.payload, EventPayload::Kf(_) | EventPayload::Mut(_))).map(|e| e.t).collect();
    reads.sort_unstable();
    reads.dedup();
    let mut ahead = Worst::default();
    let mut outside = Worst::default();
    let mut broken = Worst::default();
    // (Times are rounded to 1 ms on their own.)
    let mut clock = |t: u64, start: f64, what: &dyn Fn() -> String| {
        let by = reads.get(reads.partition_point(|r| *r <= t) + 1).copied().unwrap_or(end);
        if start > end as f64 + 1.0 {
            outside.add(start - end as f64, || format!("{} reported @{t}ms starts @{start:.0}ms, after the timeline ends ({end}ms)", what()));
        } else if start > by as f64 + 1.0 {
            ahead.add(start - t as f64, || format!("{} reported @{t}ms only starts @{start:.0}ms", what()));
        }
    };
    for ev in &doc.events {
        let mut frames: Vec<&FrameSnapshot> = Vec::new();
        let mut trees: Vec<&DomNode> = Vec::new();
        let mut transitions: Vec<&Transition> = Vec::new();
        match &ev.payload {
            EventPayload::Kf(kf) => frames.push(&kf.frame),
            EventPayload::Mut(m) => {
                trees.extend(m.add.iter().map(|a| &a.n));
                transitions.extend(&m.tr);
                for (id, name, a) in &m.anim {
                    if let Some((start, rate)) = a
                        && *rate != 0.0
                    {
                        clock(ev.t, *start, &|| format!("animation '{name}' of n{id}"));
                    }
                }
            }
            _ => {}
        }
        loop {
            if let Some(f) = frames.pop() {
                for (id, name, start, _) in f.anims.iter().filter(|a| a.3 != 0.0) {
                    clock(ev.t, *start, &|| format!("animation '{name}' of n{id}"));
                }
                transitions.extend(&f.trans);
                trees.push(&f.tree);
            } else if let Some(n) = trees.pop() {
                match n {
                    DomNode::Frame { frame, .. } => frames.push(frame),
                    n => trees.extend(n.children().into_iter().flatten()),
                }
            } else {
                break;
            }
        }
        for tr in transitions {
            let what = || format!("transition of {} on n{}", tr.p, tr.id);
            if tr.d < 0.0 || tr.span.is_some_and(|[a, b]| a > b) {
                broken.add(0.0, || format!("{} reported @{}ms has a negative length", what(), ev.t));
            }
            clock(ev.t, tr.span.map_or(tr.t, |s| s[0].max(tr.t)), &what);
        }
    }
    [("CLOCK_OUT_OF_TIMELINE", outside), ("CLOCK_AHEAD_OF_EVENT", ahead), ("INVALID_CLOCK", broken)]
        .into_iter()
        .filter(|(_, w)| w.count > 0)
        .map(|(code, w)| {
            let more = if w.count > 1 { format!(" ({} in all)", w.count) } else { String::new() };
            InvariantViolation { code: code.into(), message: format!("{}{more}: replays show the wrong moment of it", w.what) }
        })
        .collect()
}

#[derive(Default)]
struct Worst {
    count: usize,
    by: f64,
    what: String,
}

impl Worst {
    fn add(&mut self, by: f64, what: impl FnOnce() -> String) {
        self.count += 1;
        if self.count == 1 || by > self.by {
            self.by = by;
            self.what = what();
        }
    }
}
