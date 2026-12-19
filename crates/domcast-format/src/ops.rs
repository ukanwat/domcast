//! Shared pieces of the pure document operations (`annotate`, `semdiff`, `freeze`): one error
//! type, so the CLI and the wasm bindings map the same failure to the same code and exit class,
//! and state lookup at a timestamp with those errors.

use crate::codec::DcastError;
use crate::schema::DcastDocument;
use crate::state::{VirtualDom, reconstruct_at};
use std::fmt;

/// Which CLI exit class an error belongs to (`SCHEMA.md` §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpErrorKind {
    /// Exit 2: bad arguments, selector syntax or timestamp range.
    Invalid,
    /// Exit 3: node id, annotation id or keyframe not found.
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    pub kind: OpErrorKind,
    /// Machine-readable code, e.g. `ANNOTATION_NOT_FOUND`.
    pub code: &'static str,
    pub message: String,
}

impl OpError {
    pub fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind: OpErrorKind::Invalid,
            code,
            message: message.into(),
        }
    }

    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind: OpErrorKind::NotFound,
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for OpError {}

pub type OpResult<T> = std::result::Result<T, OpError>;

/// The reconstructed state at `t_ms` (`None` = the final state). A timestamp past the
/// recording's duration is an invalid range; one before the first keyframe is not found.
pub fn state_at(doc: &DcastDocument, t_ms: Option<u64>) -> OpResult<(u64, VirtualDom)> {
    let duration = doc.computed_duration_ms();
    let t = match t_ms {
        Some(t) if t > duration => {
            return Err(OpError::invalid(
                "INVALID_TIMESTAMP",
                format!("{t}ms is past the end of the recording ({duration}ms)"),
            ));
        }
        Some(t) => t,
        None => duration.max(doc.events.last().map(|e| e.t).unwrap_or(0)),
    };
    match reconstruct_at(doc, t) {
        Ok(dom) => Ok((t, dom)),
        Err(DcastError::NoKeyframe { .. }) => Err(OpError::not_found(
            "NO_KEYFRAME",
            format!("no keyframe at or before {t}ms"),
        )),
        Err(e) => Err(OpError::invalid("STATE_FAILED", e.to_string())),
    }
}
