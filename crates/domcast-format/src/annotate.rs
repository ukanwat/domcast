//! The annotations track: add, list, remove and retime data-only annotations
//! (`DcastDocument::annotations`). Pure functions over the document; no rendering.

use crate::ops::{OpError, OpResult, state_at};
use crate::schema::{ANNOTATION_KINDS, Annotation, DcastDocument};
use crate::selector::SelectorList;

/// Adds `ann` to the track, keeping it sorted by `t` (stable for equal `t`), and returns its id.
///
/// An empty `ann.id` gets the next free `a<N>`. Checks: known `kind`, non-empty `text`, the
/// annotation lies inside the recording, `target.sel` parses, and `target.id` names a node that
/// exists at `t` (node ids are per navigation epoch, so the epoch active at `t` is the one meant).
pub fn add_annotation(doc: &mut DcastDocument, mut ann: Annotation) -> OpResult<String> {
    if !ANNOTATION_KINDS.contains(&ann.kind.as_str()) {
        return Err(OpError::invalid(
            "INVALID_ANNOTATION_KIND",
            format!("unknown annotation kind '{}' (expected note, chapter or callout)", ann.kind),
        ));
    }
    if ann.text.trim().is_empty() {
        return Err(OpError::invalid("INVALID_ANNOTATION", "annotation text is empty"));
    }
    let duration = doc.computed_duration_ms();
    let end = ann.t.saturating_add(ann.dur.unwrap_or(0));
    if end > duration {
        return Err(OpError::invalid(
            "INVALID_TIMESTAMP",
            format!("annotation {}ms..{end}ms ends past the recording ({duration}ms)", ann.t),
        ));
    }
    if let Some(target) = &ann.target {
        if let Some(sel) = &target.sel {
            SelectorList::parse(sel)
                .map_err(|e| OpError::invalid("INVALID_SELECTOR", e.to_string()))?;
        }
        if let Some(id) = target.id {
            let (_, dom) = state_at(doc, Some(ann.t))?;
            if !dom.nodes.contains_key(&id) {
                return Err(OpError::not_found(
                    "NODE_NOT_FOUND",
                    format!("node n{id} does not exist at {}ms", ann.t),
                ));
            }
        }
    }
    if ann.id.is_empty() {
        ann.id = next_id(doc);
    } else if doc.annotations.iter().any(|a| a.id == ann.id) {
        return Err(OpError::invalid(
            "DUPLICATE_ANNOTATION_ID",
            format!("annotation id '{}' already exists", ann.id),
        ));
    }
    let id = ann.id.clone();
    let at = doc.annotations.partition_point(|a| a.t <= ann.t);
    doc.annotations.insert(at, ann);
    Ok(id)
}

/// Removes the annotations with these ids and returns them. All ids must exist (nothing is
/// removed otherwise).
pub fn remove_annotations(doc: &mut DcastDocument, ids: &[String]) -> OpResult<Vec<Annotation>> {
    if let Some(missing) = ids.iter().find(|id| !doc.annotations.iter().any(|a| &a.id == *id)) {
        return Err(OpError::not_found(
            "ANNOTATION_NOT_FOUND",
            format!("no annotation with id '{missing}'"),
        ));
    }
    let (removed, kept) = std::mem::take(&mut doc.annotations)
        .into_iter()
        .partition(|a| ids.contains(&a.id));
    doc.annotations = kept;
    Ok(removed)
}

/// The annotations active in `[from, to]`: those whose span `[t, t + dur]` overlaps it,
/// optionally of one kind.
pub fn list_annotations<'a>(
    doc: &'a DcastDocument,
    from: u64,
    to: u64,
    kind: Option<&str>,
) -> Vec<&'a Annotation> {
    doc.annotations
        .iter()
        .filter(|a| a.t <= to && a.t.saturating_add(a.dur.unwrap_or(0)) >= from)
        .filter(|a| kind.is_none_or(|k| a.kind == k))
        .collect()
}

/// Moves annotations through a timeline edit: drops those whose start `keep` rejects, maps
/// start and end through `map` (which must be monotonic), and re-derives `dur`.
pub fn retime_annotations(
    anns: &mut Vec<Annotation>,
    keep: impl Fn(u64) -> bool,
    map: impl Fn(u64) -> u64,
) {
    anns.retain(|a| keep(a.t));
    for a in anns.iter_mut() {
        let start = map(a.t);
        if let Some(d) = a.dur {
            a.dur = Some(map(a.t.saturating_add(d)).saturating_sub(start));
        }
        a.t = start;
    }
    anns.sort_by_key(|a| a.t);
}

fn next_id(doc: &DcastDocument) -> String {
    let max = doc
        .annotations
        .iter()
        .filter_map(|a| a.id.strip_prefix('a')?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    format!("a{}", max + 1)
}
