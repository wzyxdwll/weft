//! Engine-owned input, pointer cursor, and text-query types without `winit` dependencies
//! (RFC 0011).

use std::ops::Range;

use weft_render::FontWeight;

/// A key press, translated by the host (RFC 0011 Keys).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPress {
    /// Logical key identity.
    pub key: Key,
    /// The key's text, as the platform reports it (winit `KeyEvent::text`).
    pub text: Option<Box<str>>,
    /// Active modifier state at the time of the press.
    pub modifiers: Modifiers,
    /// Whether this press is an OS key repeat.
    pub repeat: bool,
}

/// Logical key handled by the engine (RFC 0011 Keys).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Key {
    Tab,
    Enter,
    Space,
    Escape,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    Backspace,
    Delete,
    /// A key that the platform's IME processed (winit `NamedKey::Process`).
    Process,
    /// Every other key, including keys with text.
    Other,
}

/// Modifier key state tracked by the host and attached to each [`KeyPress`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub super_key: bool,
}

/// Result of handling a [`KeyPress`] in [`crate::FrameCoordinator::on_key_pressed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyOutcome {
    /// Whether the engine consumed the key. The host closes the window only on an
    /// unconsumed Escape (RFC 0011 Keys, Escape and closing).
    pub consumed: bool,
    /// Whether the host should request a redraw.
    pub needs_redraw: bool,
}

/// Pointer cursor requested by the engine for the current hover target (RFC 0011).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerCursor {
    Default,
    Pointer,
    Text,
}

/// Translated mouse-wheel scroll delta without `winit` types (RFC 0011 ScrollView).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelDelta {
    /// Scroll delta in lines (`winit::event::MouseScrollDelta::LineDelta`).
    Lines { x: f32, y: f32 },
    /// Scroll delta in physical pixels (`winit::event::MouseScrollDelta::PixelDelta`).
    Pixels { x: f64, y: f64 },
}

/// Maximum UTF-8 byte length accepted for an IME preedit string (RFC 0011 Limits).
///
/// A preedit event whose text exceeds this limit counts as one with empty text.
pub const MAX_IME_PREEDIT_BYTES: usize = 64 * 1024;

/// Translated IME event without `winit` types (RFC 0011 IME).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeEvent {
    /// Platform IME input has been enabled.
    Enabled,
    /// Platform IME preedit string with an optional byte cursor range within `text`.
    Preedit {
        text: String,
        cursor: Option<Range<usize>>,
    },
    /// Platform IME committed text.
    Commit(String),
    /// Platform IME input has been disabled.
    Disabled,
}

/// Validate a preedit cursor byte range against `text` (RFC 0011 IME):
/// reversed ranges, ranges outside `text`, and non-char boundaries count as `None`.
pub(crate) fn validate_preedit_cursor(
    text: &str,
    cursor: Option<&Range<usize>>,
) -> Option<Range<usize>> {
    let range = cursor?;
    if range.start <= range.end
        && range.end <= text.len()
        && text.is_char_boundary(range.start)
        && text.is_char_boundary(range.end)
    {
        Some(range.start..range.end)
    } else {
        None
    }
}

/// Single-line text geometry queries provided by the host (RFC 0011 Text queries).
///
/// Every method lays out `text` on one line with no width limit and start alignment, matching
/// `weft_render::PaintCommand::DrawTextLine`.
pub trait TextQuery {
    /// Visual width of `text` laid out as a single line, including trailing spaces.
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32;

    /// X position of the caret at `byte` (downstream place), measured from the line's left edge.
    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32;

    /// Byte offset of the char boundary nearest to `x` (measured from the line's left edge),
    /// or `None` when the host cannot lay out the line.
    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize>;

    /// Visual x extents of every cluster that contains a byte of `range`, measured from the
    /// line's left edge.
    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)>;
}

impl<T: TextQuery + ?Sized> TextQuery for &mut T {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        (**self).line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        (**self).line_caret_x(text, font_size, weight, byte)
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        (**self).line_boundary_at(text, font_size, weight, x)
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        (**self).line_spans(text, font_size, weight, range)
    }
}

/// Text query stub returning empty answers when no text engine is available.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct EmptyTextQuery;

#[cfg(any(test, feature = "test-support"))]
impl TextQuery for EmptyTextQuery {
    fn line_width(&mut self, _text: &str, _font_size: f32, _weight: FontWeight) -> f32 {
        0.0
    }

    fn line_caret_x(
        &mut self,
        _text: &str,
        _font_size: f32,
        _weight: FontWeight,
        _byte: usize,
    ) -> f32 {
        0.0
    }

    fn line_boundary_at(
        &mut self,
        _text: &str,
        _font_size: f32,
        _weight: FontWeight,
        _x: f32,
    ) -> Option<usize> {
        None
    }

    fn line_spans(
        &mut self,
        _text: &str,
        _font_size: f32,
        _weight: FontWeight,
        _range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        Vec::new()
    }
}

/// Round `byte` down to the nearest UTF-8 character boundary within `text`.
pub(crate) fn floor_char_boundary(text: &str, byte: usize) -> usize {
    let mut idx = byte.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Convert a Unicode scalar index (`0..=text.chars().count()`) to a byte offset in `text`.
pub(crate) fn scalar_to_byte(text: &str, scalar_index: usize) -> usize {
    text.char_indices()
        .nth(scalar_index)
        .map_or(text.len(), |(byte, _)| byte)
}

/// Convert a byte offset in `text` (rounded down to a char boundary and clamped) to a scalar
/// index (`0..=text.chars().count()`).
pub(crate) fn byte_to_scalar(text: &str, byte: usize) -> usize {
    let clamped = floor_char_boundary(text, byte);
    text[..clamped].chars().count()
}

/// Shared deterministic text-query fake for engine and host tests (RFC 0011): advances
/// `0.5 * font_size` per Unicode scalar value, multiplied by `1.1` for `FontWeight::Bold`.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct FakeTextQuery;

#[cfg(any(test, feature = "test-support"))]
impl FakeTextQuery {
    fn char_width(font_size: f32, weight: FontWeight) -> f32 {
        let weight_factor = match weight {
            FontWeight::Regular | FontWeight::Medium => 1.0,
            FontWeight::Bold => 1.1,
        };
        font_size * 0.5 * weight_factor
    }
}

#[cfg(any(test, feature = "test-support"))]
impl TextQuery for FakeTextQuery {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        if !font_size.is_finite() || font_size <= 0.0 {
            return 0.0;
        }
        text.chars().count() as f32 * Self::char_width(font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        if !font_size.is_finite() || font_size <= 0.0 {
            return 0.0;
        }
        let clamped = floor_char_boundary(text, byte);
        text[..clamped].chars().count() as f32 * Self::char_width(font_size, weight)
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        if !x.is_finite() || !font_size.is_finite() || font_size <= 0.0 {
            return None;
        }
        if x <= 0.0 {
            return Some(0);
        }
        let cw = Self::char_width(font_size, weight);
        let count = text.chars().count();
        let max_x = count as f32 * cw;
        let scalar_idx = if x >= max_x {
            count
        } else {
            ((x / cw).round().max(0.0) as usize).min(count)
        };
        Some(scalar_to_byte(text, scalar_idx))
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        if !font_size.is_finite() || font_size <= 0.0 {
            return Vec::new();
        }
        let start = range.start.min(text.len());
        let end = range.end.min(text.len());
        if start >= end {
            return Vec::new();
        }
        let cw = Self::char_width(font_size, weight);
        let mut first: Option<usize> = None;
        let mut last: usize = 0;
        for (scalar_idx, (byte_idx, ch)) in text.char_indices().enumerate() {
            let byte_end = byte_idx + ch.len_utf8();
            if byte_idx < end && start < byte_end {
                if first.is_none() {
                    first = Some(scalar_idx);
                }
                last = scalar_idx;
            }
        }
        match first {
            Some(first_idx) => vec![(first_idx as f32 * cw, (last + 1) as f32 * cw)],
            None => Vec::new(),
        }
    }
}
