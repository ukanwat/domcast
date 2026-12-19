use domcast_format::{
    AudioKind, AudioTrack, DcastArchive, DcastError, DcastEvent, EventPayload, FLAG_HAS_AUDIO,
    FLAG_HAS_TRACE, FLAG_SANITIZED, KfEvent, Result, reconstruct_at, retime_annotations,
};

#[derive(Debug, Clone)]
pub struct AudioAddition {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub start_ms: u64,
    pub kind: AudioKind,
    pub gain: Option<f64>,
}

/// Non-destructive timeline surgery options.
#[derive(Debug, Clone, Default)]
pub struct EditOpts {
    /// Keep only `[start_ms, end_ms]`.
    pub trim: Option<(u64, u64)>,
    /// Remove `[start_ms, end_ms]` windows (non-overlapping or overlapping handled cleanly).
    pub cuts: Vec<(u64, u64)>,
    /// Collapse dead pauses longer than `threshold_ms` down to `target_ms`.
    pub compress_idle: Option<(u64, u64)>,
    /// Global playback speed multiplier (e.g. `1.25` speeds up by 25%).
    pub speed: Option<f64>,
    /// Piecewise speed multipliers `(start_ms, end_ms, factor)`.
    pub speed_ranges: Vec<(u64, u64, f64)>,
    /// Audio tracks to attach.
    pub audio_additions: Vec<AudioAddition>,
}

/// `compress_idle` setting for a pause threshold: pauses longer than `threshold_ms`
/// collapse to a third of it, capped at 500ms.
pub fn compress_idle_opts(threshold_ms: u64) -> (u64, u64) {
    (threshold_ms, (threshold_ms / 3).min(500))
}

/// Applies trim, cut, idle compression, speed scaling, and audio additions to an archive.
pub fn edit(archive: &DcastArchive, opts: &EditOpts) -> Result<DcastArchive> {
    let mut out = archive.clone();

    // 1. Trim to [start, end].
    if let Some((start, end)) = opts.trim {
        // The part of the request inside the recording; never extended past its end.
        let duration = out.doc.computed_duration_ms();
        let (start, end) = (start.min(duration), end.min(duration));
        if start >= end {
            return Err(DcastError::InvalidSelector(format!(
                "trim range {}..{} does not overlap the recording (0..{duration})",
                opts.trim.unwrap().0,
                opts.trim.unwrap().1
            )));
        }
        apply_trim(&mut out, start, end)?;
    }

    // 2. Cut ranges (applied from latest to earliest so offsets stay exact).
    if !opts.cuts.is_empty() {
        let mut cuts = opts.cuts.clone();
        cuts.sort_by_key(|&(s, _)| s);
        let merged = merge_ranges(&cuts);
        for (start, end) in merged.into_iter().rev() {
            apply_cut(&mut out, start, end)?;
        }
    }

    // 3. Compress idle gaps > threshold down to target.
    if let Some((threshold_ms, target_ms)) = opts.compress_idle {
        apply_compress_idle(&mut out, threshold_ms, target_ms);
    }

    // 4. Piecewise & global speed scaling.
    if opts.speed.is_some() || !opts.speed_ranges.is_empty() {
        apply_speed(&mut out, opts.speed, &opts.speed_ranges)?;
    }

    // 5. Add audio tracks.
    for (i, add) in opts.audio_additions.iter().enumerate() {
        let hash = out.add_asset(add.bytes.clone(), add.mime.clone(), None);
        out.doc.audio.push(AudioTrack {
            id: format!("audio-{}-{i}", out.doc.audio.len() + 1),
            asset: hash,
            start_ms: add.start_ms,
            offset_ms: None,
            gain: add.gain,
            kind: add.kind,
            extra: Default::default(),
        });
        out.flags |= FLAG_HAS_AUDIO;
    }

    // Each transform carried `meta.duration_ms` (trailing idle included); never end before
    // the last event.
    let last_t = out.doc.events.last().map(|e| e.t).unwrap_or(0);
    out.doc.meta.duration_ms = out.doc.meta.duration_ms.max(last_t);
    out.rebuild_asset_offsets()?;
    Ok(out)
}

fn apply_trim(archive: &mut DcastArchive, start: u64, end: u64) -> Result<()> {
    let needs_start_kf = !archive
        .doc
        .events
        .iter()
        .any(|e| e.t == start && matches!(e.payload, EventPayload::Kf(_)));

    let start_kf = if needs_start_kf {
        reconstruct_at(&archive.doc, start).ok().map(|dom| {
            DcastEvent::new(
                0,
                EventPayload::Kf(KfEvent {
                    epoch: dom.epoch,
                    frame: dom.to_frame_snapshot(),
                    extra: Default::default(),
                }),
            )
        })
    } else {
        None
    };

    let mut kept = Vec::new();
    if let Some(kf) = start_kf {
        let epoch = kf.payload.epoch().unwrap_or(0);
        kept.push(kf);
        kept.extend(carried_state(&archive.doc.events, start, epoch, 0));
    }
    for mut ev in std::mem::take(&mut archive.doc.events) {
        if ev.t >= start && ev.t <= end {
            ev.t -= start;
            kept.push(ev);
        }
    }
    archive.doc.events = kept;

    // Update pages.
    let mut new_pages = Vec::new();
    let mut last_before = None;
    for p in &archive.doc.meta.pages {
        if p.t < start {
            last_before = Some(p.clone());
        } else if p.t <= end {
            let mut np = p.clone();
            np.t -= start;
            new_pages.push(np);
        }
    }
    if new_pages.first().map(|p| p.t != 0).unwrap_or(true)
        && let Some(mut p) = last_before
    {
        p.t = 0;
        new_pages.insert(0, p);
    }
    archive.doc.meta.pages = new_pages;

    // Update markers.
    archive.doc.meta.markers.retain_mut(|m| {
        if m.t >= start && m.t <= end {
            m.t -= start;
            true
        } else {
            false
        }
    });

    retime_annotations(
        &mut archive.doc.annotations,
        |t| t >= start && t <= end,
        |t| t.clamp(start, end) - start,
    );

    // Update audio tracks.
    for track in &mut archive.doc.audio {
        if track.start_ms < start {
            let shift = start - track.start_ms;
            track.offset_ms = Some(track.offset_ms.unwrap_or(0) + shift);
            track.start_ms = 0;
        } else {
            track.start_ms -= start;
        }
    }

    archive.doc.meta.duration_ms = end - start;
    Ok(())
}

/// State that a synthesized keyframe at `at` does not carry, restamped to `new_t`: each pixel
/// tile's decode chain (its last key frame up to its last frame at or before `at`; a delta
/// frame alone is undecodable) and each media element's playback state, advanced to `at`.
fn carried_state(events: &[DcastEvent], at: u64, epoch: u32, new_t: u64) -> Vec<DcastEvent> {
    use std::collections::BTreeMap;
    let mut chains: BTreeMap<u32, Vec<DcastEvent>> = BTreeMap::new();
    let mut media: BTreeMap<u32, DcastEvent> = BTreeMap::new();
    for ev in events.iter().filter(|e| e.t <= at && e.payload.epoch() == Some(epoch)) {
        match &ev.payload {
            EventPayload::Tile(t) => {
                let chain = chains.entry(t.id).or_default();
                if t.key {
                    chain.clear();
                }
                chain.push(DcastEvent::new(new_t, ev.payload.clone()));
            }
            EventPayload::Media(m) => {
                let mut m = m.clone();
                if !m.p {
                    m.ct += (at - ev.t) as f64 / 1000.0 * m.r;
                }
                media.insert(m.id, DcastEvent::new(new_t, EventPayload::Media(m)));
            }
            _ => {}
        }
    }
    chains
        .into_values()
        .filter(|c| c.first().is_some_and(|e| matches!(&e.payload, EventPayload::Tile(t) if t.key)))
        .flatten()
        .chain(media.into_values())
        .collect()
}

fn apply_cut(archive: &mut DcastArchive, start: u64, end: u64) -> Result<()> {
    if end <= start {
        return Ok(());
    }
    let cut_len = end - start;
    let duration = archive.doc.computed_duration_ms();
    archive.doc.meta.duration_ms = duration.saturating_sub(end.min(duration).saturating_sub(start));

    // Capture state at `end` so playback after the cut stays exact.
    let has_kf_at_end = archive
        .doc
        .events
        .iter()
        .any(|e| e.t == end && matches!(e.payload, EventPayload::Kf(_)));
    let has_events_after = archive.doc.events.iter().any(|e| e.t >= end);
    let bridge_kf = if has_events_after && !has_kf_at_end {
        reconstruct_at(&archive.doc, end).ok().map(|dom| {
            let mut bridge = vec![DcastEvent::new(
                start,
                EventPayload::Kf(KfEvent {
                    epoch: dom.epoch,
                    frame: dom.to_frame_snapshot(),
                    extra: Default::default(),
                }),
            )];
            bridge.extend(carried_state(&archive.doc.events, end, dom.epoch, start));
            bridge
        })
    } else {
        None
    };

    let mut kept = Vec::new();
    let mut inserted_bridge = false;
    for mut ev in std::mem::take(&mut archive.doc.events) {
        if ev.t < start {
            kept.push(ev);
        } else if ev.t >= end {
            if !inserted_bridge {
                if let Some(bridge) = bridge_kf.clone() {
                    kept.extend(bridge);
                }
                inserted_bridge = true;
            }
            ev.t -= cut_len;
            kept.push(ev);
        }
    }
    archive.doc.events = kept;

    archive.doc.meta.pages.retain_mut(|p| {
        if p.t < start {
            true
        } else if p.t >= end {
            p.t -= cut_len;
            true
        } else {
            false
        }
    });
    archive.doc.meta.markers.retain_mut(|m| {
        if m.t < start {
            true
        } else if m.t >= end {
            m.t -= cut_len;
            true
        } else {
            false
        }
    });
    retime_annotations(
        &mut archive.doc.annotations,
        |t| t < start || t >= end,
        |t| if t < start { t } else if t >= end { t - cut_len } else { start },
    );
    for track in &mut archive.doc.audio {
        if track.start_ms >= end {
            track.start_ms -= cut_len;
        } else if track.start_ms > start {
            track.start_ms = start;
        }
    }
    Ok(())
}

fn apply_compress_idle(archive: &mut DcastArchive, threshold_ms: u64, target_ms: u64) {
    if archive.doc.events.is_empty() || threshold_ms <= target_ms {
        return;
    }
    let duration = archive.doc.computed_duration_ms();

    let mut shift_points: Vec<(u64, u64)> = Vec::new(); // (orig_t, cumulative_removed)
    let mut removed = 0u64;
    let mut prev_t = archive.doc.events[0].t;

    for ev in &mut archive.doc.events {
        let gap = ev.t.saturating_sub(prev_t);
        if gap > threshold_ms {
            removed += gap - target_ms;
            shift_points.push((ev.t, removed));
        }
        prev_t = ev.t;
        ev.t = ev.t.saturating_sub(removed);
    }

    let map_t = |orig_t: u64| -> u64 {
        let mut r = 0u64;
        for &(pt, rem) in &shift_points {
            if orig_t >= pt {
                r = rem;
            } else {
                break;
            }
        }
        orig_t.saturating_sub(r)
    };

    for p in &mut archive.doc.meta.pages {
        p.t = map_t(p.t);
    }
    for m in &mut archive.doc.meta.markers {
        m.t = map_t(m.t);
    }
    for a in &mut archive.doc.audio {
        a.start_ms = map_t(a.start_ms);
    }
    retime_annotations(&mut archive.doc.annotations, |_| true, map_t);
    // Trailing idle (after the last event) is an idle gap too.
    let mut new_duration = map_t(duration);
    let tail = duration.saturating_sub(prev_t);
    if tail > threshold_ms {
        new_duration = new_duration.saturating_sub(tail - target_ms);
    }
    archive.doc.meta.duration_ms = new_duration;
}

fn apply_speed(
    archive: &mut DcastArchive,
    global_factor: Option<f64>,
    ranges: &[(u64, u64, f64)],
) -> Result<()> {
    if let Some(f) = global_factor
        && (!f.is_finite() || f <= 0.0)
    {
        return Err(DcastError::InvalidSelector(format!(
            "invalid speed factor {f}: must be > 0"
        )));
    }
    for &(s, e, f) in ranges {
        if s > e || !f.is_finite() || f <= 0.0 {
            return Err(DcastError::InvalidSelector(format!(
                "invalid speed range {s}..{e}={f}"
            )));
        }
    }

    let default_factor = global_factor.unwrap_or(1.0);
    let max_t = archive.doc.computed_duration_ms();

    // Build piecewise boundaries.
    let mut bounds: Vec<u64> = vec![0, max_t];
    for &(s, e, _) in ranges {
        bounds.push(s);
        bounds.push(e);
    }
    bounds.sort();
    bounds.dedup();

    let mut segments: Vec<(u64, u64, f64, f64)> = Vec::new(); // (orig_start, orig_end, factor, new_start)
    let mut acc = 0.0f64;
    for w in bounds.windows(2) {
        let s = w[0];
        let e = w[1];
        if e <= s {
            continue;
        }
        let mid = s + (e - s) / 2;
        let factor = ranges
            .iter()
            .rev()
            .find(|&&(rs, re, _)| mid >= rs && mid <= re)
            .map(|&(_, _, f)| f)
            .unwrap_or(default_factor);
        segments.push((s, e, factor, acc));
        acc += (e - s) as f64 / factor;
    }

    let map_t = |orig_t: u64| -> u64 {
        for &(s, e, factor, new_s) in &segments {
            if orig_t >= s && orig_t <= e {
                return (new_s + (orig_t - s) as f64 / factor).round() as u64;
            }
        }
        (acc + orig_t.saturating_sub(max_t) as f64 / default_factor).round() as u64
    };

    for ev in &mut archive.doc.events {
        ev.t = map_t(ev.t);
    }
    for p in &mut archive.doc.meta.pages {
        p.t = map_t(p.t);
    }
    for m in &mut archive.doc.meta.markers {
        m.t = map_t(m.t);
    }
    for a in &mut archive.doc.audio {
        a.start_ms = map_t(a.start_ms);
    }
    retime_annotations(&mut archive.doc.annotations, |_| true, map_t);
    archive.doc.meta.duration_ms = map_t(max_t);
    Ok(())
}

fn merge_ranges(sorted: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for &(s, e) in sorted {
        if e <= s {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    merged
}

/// Stitches multiple `.dcast` archives sequentially with offset timestamps, bumped epochs,
/// merged deduplicated assets, and merged `pages`/`markers`/`audio`.
pub fn concat(archives: Vec<DcastArchive>) -> Result<DcastArchive> {
    if archives.is_empty() {
        return Err(DcastError::InvalidSelector(
            "concat requires at least one archive".into(),
        ));
    }

    let mut iter = archives.into_iter();
    let mut base = iter.next().unwrap();
    let mut t_offset = base.doc.computed_duration_ms().max(base.doc.meta.duration_ms);
    let mut next_epoch = max_epoch(&base).map(|e| e + 1).unwrap_or(1);
    let mut all_sanitized = base.is_sanitized();
    let mut any_audio = base.has_audio();
    let mut any_trace = base.has_trace();

    for part in iter {
        all_sanitized &= part.is_sanitized();
        any_audio |= part.has_audio();
        any_trace |= part.has_trace();

        let part_duration = part.doc.computed_duration_ms().max(part.doc.meta.duration_ms);
        let part_epoch_bump = next_epoch;

        // Compute max epoch in this part so the following part gets a fresh disjoint range.
        let part_max_epoch = max_epoch(&part).unwrap_or(0);
        next_epoch = part_epoch_bump + part_max_epoch + 1;

        // Merge assets (SHA-256 content-addressed).
        for (key, entry) in part.doc.assets {
            if let Some(bytes) = part.assets.get(&key) {
                base.assets.entry(key.clone()).or_insert_with(|| bytes.clone());
                base.doc.assets.entry(key).or_insert(entry);
            }
        }

        // Merge audio tracks with timestamp offset.
        for (i, mut track) in part.doc.audio.into_iter().enumerate() {
            track.id = format!("{}-{part_epoch_bump}-{i}", track.id);
            track.start_ms = track.start_ms.saturating_add(t_offset);
            base.doc.audio.push(track);
        }

        // Merge pages & markers.
        for mut page in part.doc.meta.pages {
            page.t = page.t.saturating_add(t_offset);
            page.epoch += part_epoch_bump;
            base.doc.meta.pages.push(page);
        }
        for mut marker in part.doc.meta.markers {
            marker.t = marker.t.saturating_add(t_offset);
            base.doc.meta.markers.push(marker);
        }
        for mut ann in part.doc.annotations {
            ann.t = ann.t.saturating_add(t_offset);
            // Annotation ids are unique per file; a clashing id from a later part gets the
            // part's epoch bump as a suffix.
            if base.doc.annotations.iter().any(|a| a.id == ann.id) {
                ann.id = format!("{}-{part_epoch_bump}", ann.id);
            }
            base.doc.annotations.push(ann);
        }

        // Merge events with timestamp offset + bumped epoch.
        for mut ev in part.doc.events {
            ev.t = ev.t.saturating_add(t_offset);
            if let Some(ep) = ev.payload.epoch_mut() {
                *ep += part_epoch_bump;
            }
            base.doc.events.push(ev);
        }

        t_offset = t_offset.saturating_add(part_duration);
    }

    base.doc.meta.duration_ms = t_offset;
    let mut flags = 0u32;
    if any_audio {
        flags |= FLAG_HAS_AUDIO;
    }
    if any_trace {
        flags |= FLAG_HAS_TRACE;
    }
    if all_sanitized {
        flags |= FLAG_SANITIZED;
    }
    base.flags = flags;
    base.rebuild_asset_offsets()?;
    Ok(base)
}

fn max_epoch(archive: &DcastArchive) -> Option<u32> {
    archive
        .doc
        .events
        .iter()
        .filter_map(|e| e.payload.epoch())
        .max()
}
