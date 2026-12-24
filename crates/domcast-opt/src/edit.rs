use domcast_format::{
    AudioKind, AudioTrack, DcastArchive, DcastError, FLAG_HAS_AUDIO, FLAG_HAS_TRACE, FLAG_SANITIZED, Result, TimeMap, retime,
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

/// Every step that moves time is a [`TimeMap`] put through [`retime`], which changes every time
/// value of the document together.
///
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
        retime(&mut out.doc, &TimeMap::trim(start, end));
    }

    // 2. Cut ranges.
    if !opts.cuts.is_empty() {
        let mut cuts = opts.cuts.clone();
        cuts.sort_by_key(|&(s, _)| s);
        retime(&mut out.doc, &TimeMap::cut(&merge_ranges(&cuts)));
    }

    // 3. Compress idle gaps > threshold down to target.
    if let Some((threshold_ms, target_ms)) = opts.compress_idle {
        let ranges = idle_ranges(&out, threshold_ms, target_ms);
        let end = out.doc.timeline_end();
        retime(&mut out.doc, &TimeMap::squeeze(&ranges, end));
    }

    // 4. Piecewise & global speed scaling.
    if opts.speed.is_some() || !opts.speed_ranges.is_empty() {
        let map = speed_map(&out, opts.speed, &opts.speed_ranges)?;
        retime(&mut out.doc, &map);
    }

    // (An edit may have cut away the only audio.)
    if out.doc.audio.is_empty() {
        out.flags &= !FLAG_HAS_AUDIO;
    }

    // 5. Add audio tracks.
    for (i, add) in opts.audio_additions.iter().enumerate() {
        let hash = out.add_asset(add.bytes.clone(), add.mime.clone(), None);
        out.doc.audio.push(AudioTrack {
            id: format!("audio-{}-{i}", out.doc.audio.len() + 1),
            asset: hash,
            start_ms: add.start_ms,
            offset_ms: None,
            dur_ms: None,
            rate: None,
            gain: add.gain,
            kind: add.kind,
            extra: Default::default(),
        });
        out.flags |= FLAG_HAS_AUDIO;
    }

    out.rebuild_asset_offsets()?;
    Ok(out)
}

/// The stretches of a pause longer than `threshold_ms` that go so it lasts `target_ms`: its
/// start stays (what an action set off is still seen settling), the rest is removed. The time
/// after the last event is a pause too.
fn idle_ranges(archive: &DcastArchive, threshold_ms: u64, target_ms: u64) -> Vec<(u64, u64)> {
    let end = archive.doc.timeline_end();
    let times: Vec<u64> = archive.doc.events.iter().map(|e| e.t).collect();
    if threshold_ms <= target_ms || times.is_empty() {
        return Vec::new();
    }
    let next = times.iter().skip(1).copied().chain([end]);
    times.iter().zip(next).filter(|(t, next)| next.saturating_sub(**t) > threshold_ms).map(|(t, next)| (t + target_ms, next)).collect()
}

fn speed_map(archive: &DcastArchive, global_factor: Option<f64>, ranges: &[(u64, u64, f64)]) -> Result<TimeMap> {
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
    let mut bounds: Vec<u64> = vec![0, archive.doc.timeline_end()];
    for &(s, e, _) in ranges {
        bounds.extend([s, e]);
    }
    bounds.sort();
    bounds.dedup();
    let last = bounds[bounds.len() - 1] as f64;
    let kept = bounds.windows(2).map(|w| {
        let mid = w[0] + (w[1] - w[0]) / 2;
        // The last range given for a time wins.
        let factor = ranges.iter().rev().find(|(s, e, _)| (*s..=*e).contains(&mid)).map_or(default_factor, |r| r.2);
        (w[0] as f64, w[1] as f64, factor)
    });
    Ok(TimeMap::speed(kept.chain([(last, f64::INFINITY, default_factor)])))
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
    // Through the map like every part: its audio ends where the next part begins.
    let mut t_offset = base.doc.timeline_end();
    retime(&mut base.doc, &TimeMap::shift(0, t_offset));
    let mut next_epoch = max_epoch(&base).map(|e| e + 1).unwrap_or(1);
    let mut all_sanitized = base.is_sanitized();
    let mut any_audio = base.has_audio();
    let mut any_trace = base.has_trace();

    for mut part in iter {
        all_sanitized &= part.is_sanitized();
        any_audio |= part.has_audio();
        any_trace |= part.has_trace();

        let part_duration = part.doc.timeline_end();
        retime(&mut part.doc, &TimeMap::shift(t_offset, part_duration));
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

        // Merge audio tracks.
        for (i, mut track) in part.doc.audio.into_iter().enumerate() {
            track.id = format!("{}-{part_epoch_bump}-{i}", track.id);
            base.doc.audio.push(track);
        }

        // Merge pages & markers.
        for mut page in part.doc.meta.pages {
            page.epoch += part_epoch_bump;
            base.doc.meta.pages.push(page);
        }
        base.doc.meta.markers.extend(part.doc.meta.markers);
        for mut ann in part.doc.annotations {
            // Annotation ids are unique per file; a clashing id from a later part gets the
            // part's epoch bump as a suffix.
            if base.doc.annotations.iter().any(|a| a.id == ann.id) {
                ann.id = format!("{}-{part_epoch_bump}", ann.id);
            }
            base.doc.annotations.push(ann);
        }

        // Merge events with bumped epoch.
        for mut ev in part.doc.events {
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
