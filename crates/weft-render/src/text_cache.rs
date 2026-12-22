//! Shaped text kept from one redraw to the next, for [`TextEngine`](crate::TextEngine).
//!
//! Shaping depends on the text, the font size and the weight, not on the width or the alignment.
//! An entry is therefore shaped once, and only broken into lines again for another width or
//! alignment.

use std::collections::HashMap;

use parley::{Alignment, AlignmentOptions, Layout};
use weft_layout::Size;

use crate::{FontWeight, TextAlign};

/// Most texts kept at once. One frame holds at most 20,000 elements; twice that leaves room for
/// the texts of the previous redraw.
pub(crate) const MAX_TEXTS: usize = 40_000;

/// Most bytes of key text kept at once. One frame holds at most 512 KiB of strings; twice that
/// leaves room for the texts of the previous redraw.
pub(crate) const MAX_TEXT_BYTES: usize = 1024 * 1024;

/// Most measured sizes kept per entry. Without a limit a window resize grows the list forever,
/// and many labels with one text and different widths make the search quadratic.
pub(crate) const MAX_SIZES: usize = 32;

/// Font size bits and weight.
pub(crate) type StyleKey = (u32, FontWeight);

/// Width bits (`None` for no width limit) and alignment of a line break.
type LineBreak = (Option<u32>, TextAlign);

/// Set the alignment of `layout` and break it into lines, whether or not it was broken before.
pub(crate) fn break_layout(layout: &mut Layout<()>, max_width: Option<f32>, align: TextAlign) {
    let alignment = match align {
        TextAlign::Left => Alignment::Start,
        TextAlign::Center => Alignment::Center,
    };
    layout.set_alignment(alignment, AlignmentOptions::default());
    layout.break_all_lines(max_width);
}

/// One shaped text.
pub(crate) struct Entry {
    layout: Layout<()>,
    /// The line break `layout` has now; `None` while it is unknown.
    broken: Option<LineBreak>,
    /// Sizes measured so far, by width bits.
    sizes: Vec<(Option<u32>, Size)>,
    /// Used since the last [`TextCache::end_frame`].
    used: bool,
}

impl Entry {
    /// The layout broken for `max_width` and `align`.
    pub(crate) fn broken(&mut self, max_width: Option<f32>, align: TextAlign) -> &Layout<()> {
        let wanted = (max_width.map(f32::to_bits), align);
        if self.broken != Some(wanted) {
            // An unwinding panic must not leave a label on a half-broken layout.
            self.broken = None;
            break_layout(&mut self.layout, max_width, align);
            self.broken = Some(wanted);
        }
        &self.layout
    }

    /// The size measured before for `max_width`.
    pub(crate) fn size(&self, max_width: Option<f32>) -> Option<Size> {
        let width = max_width.map(f32::to_bits);
        self.sizes
            .iter()
            .find(|(known, _)| *known == width)
            .map(|(_, size)| *size)
    }

    pub(crate) fn remember_size(&mut self, max_width: Option<f32>, size: Size) {
        if self.sizes.len() >= MAX_SIZES {
            self.sizes.clear();
        }
        self.sizes.push((max_width.map(f32::to_bits), size));
    }
}

pub(crate) struct TextCache {
    /// One map per size and weight, so that a lookup needs no owned key.
    maps: HashMap<StyleKey, HashMap<Box<str>, Entry>>,
    texts: usize,
    bytes: usize,
    /// Whether any entry was used since the last [`TextCache::end_frame`].
    any_used: bool,
    max_texts: usize,
    max_bytes: usize,
}

impl TextCache {
    pub(crate) fn new() -> Self {
        Self::with_limits(MAX_TEXTS, MAX_TEXT_BYTES)
    }

    pub(crate) fn with_limits(max_texts: usize, max_bytes: usize) -> Self {
        Self {
            maps: HashMap::new(),
            texts: 0,
            bytes: 0,
            any_used: false,
            max_texts,
            max_bytes,
        }
    }

    pub(crate) fn contains(&self, style: StyleKey, text: &str) -> bool {
        self.maps
            .get(&style)
            .is_some_and(|map| map.contains_key(text))
    }

    /// The entry of `text`, marked as used.
    pub(crate) fn get_mut(&mut self, style: StyleKey, text: &str) -> Option<&mut Entry> {
        let entry = self.maps.get_mut(&style)?.get_mut(text)?;
        entry.used = true;
        self.any_used = true;
        Some(entry)
    }

    /// Add a text that is not in the cache, with `layout` broken for `max_width` and `align`.
    pub(crate) fn insert(
        &mut self,
        style: StyleKey,
        text: &str,
        layout: Layout<()>,
        max_width: Option<f32>,
        align: TextAlign,
    ) {
        if self.is_full_for(text) {
            self.drop_unused();
            if self.is_full_for(text) {
                self.maps.clear();
                self.texts = 0;
                self.bytes = 0;
            }
        }
        let entry = Entry {
            layout,
            broken: Some((max_width.map(f32::to_bits), align)),
            sizes: Vec::new(),
            used: true,
        };
        self.maps
            .entry(style)
            .or_default()
            .insert(Box::from(text), entry);
        self.texts += 1;
        self.bytes += text.len();
        self.any_used = true;
    }

    /// Drop what was not used since the previous call, unless nothing at all was used.
    pub(crate) fn end_frame(&mut self) {
        if !self.any_used {
            return;
        }
        self.drop_unused();
        for entry in self.maps.values_mut().flat_map(HashMap::values_mut) {
            entry.used = false;
        }
        self.any_used = false;
    }

    fn is_full_for(&self, text: &str) -> bool {
        self.texts >= self.max_texts || self.bytes.saturating_add(text.len()) > self.max_bytes
    }

    fn drop_unused(&mut self) {
        let (mut texts, mut bytes) = (0, 0);
        self.maps.retain(|_, map| {
            map.retain(|text, entry| {
                if entry.used {
                    texts += 1;
                    bytes += text.len();
                }
                entry.used
            });
            !map.is_empty()
        });
        self.texts = texts;
        self.bytes = bytes;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use vello::Scene;
    use weft_layout::Rect;

    use super::*;
    use crate::{Color, PaintCommand, TextEngine};

    const TEXTS: [&str; 9] = [
        "The quick brown fox jumps over the lazy dog",
        "中文测试内容与换行宽度",
        "abc שלום עולם def مرحبا 123",
        "a\u{0300}\u{0301} e\u{0308}o\u{0302}",
        "smile \u{1F600}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} done",
        "first line\nsecond line",
        "trailing spaces    ",
        "Pneumonoultramicroscopicsilicovolcanoconiosis",
        "",
    ];

    const SIZES: [f32; 3] = [11.0, 16.0, 23.5];
    const WEIGHTS: [FontWeight; 3] = [FontWeight::Regular, FontWeight::Medium, FontWeight::Bold];

    /// No width, zero, small, large, and back to earlier ones.
    const WIDTHS: [Option<f32>; 8] = [
        None,
        Some(0.0),
        Some(48.0),
        Some(2000.0),
        Some(48.0),
        None,
        Some(120.0),
        Some(0.0),
    ];

    fn text_command(
        text: &str,
        font_size: f32,
        weight: FontWeight,
        wrap_width: f32,
        align: TextAlign,
    ) -> PaintCommand {
        PaintCommand::DrawText {
            rect: Rect {
                x: 3.0,
                y: 5.0,
                width: wrap_width.max(10.0),
                height: 90.0,
            },
            wrap_width,
            text: Arc::from(text),
            font_size,
            weight,
            color: Color::WHITE,
            align,
        }
    }

    fn line_command(text: &str, font_size: f32, weight: FontWeight) -> PaintCommand {
        PaintCommand::DrawTextLine {
            rect: Rect {
                x: 3.0,
                y: 5.0,
                width: 80.0,
                height: 30.0,
            },
            offset_x: 7.0,
            text: Arc::from(text),
            font_size,
            weight,
            color: Color::WHITE,
        }
    }

    fn scene_of(engine: &mut TextEngine, command: &PaintCommand) -> Scene {
        let mut scene = Scene::new();
        engine.encode_text(&mut scene, command, 1.25);
        engine.encode_text_line(&mut scene, command, 1.25);
        scene
    }

    /// Compare everything but the font identity, which may differ between engines.
    fn assert_same_scene(actual: &Scene, expected: &Scene) {
        let (a, e) = (actual.encoding(), expected.encoding());
        assert!(a.path_tags == e.path_tags);
        assert!(a.path_data == e.path_data);
        assert!(a.draw_tags == e.draw_tags);
        assert!(a.draw_data == e.draw_data);
        assert!(a.transforms == e.transforms);
        assert!(a.styles == e.styles);
        let (a, e) = (&a.resources, &e.resources);
        assert!(a.normalized_coords == e.normalized_coords);
        assert!(a.patches.len() == e.patches.len());
        assert!(a.glyphs.len() == e.glyphs.len());
        for (a, e) in a.glyphs.iter().zip(&e.glyphs) {
            assert!(a.id == e.id);
            assert!(a.x.to_bits() == e.x.to_bits() && a.y.to_bits() == e.y.to_bits());
        }
        assert!(a.glyph_runs.len() == e.glyph_runs.len());
        for (a, e) in a.glyph_runs.iter().zip(&e.glyph_runs) {
            assert!(a.transform == e.transform);
            assert!(a.glyph_transform == e.glyph_transform);
            assert!(a.font_size.to_bits() == e.font_size.to_bits());
            assert!(a.font_embolden.amount == e.font_embolden.amount);
            assert!(a.hint == e.hint);
            assert!(a.normalized_coords == e.normalized_coords);
            assert!(a.glyphs == e.glyphs);
            assert!(a.font.index == e.font.index);
        }
    }

    /// An engine that has nothing cached.
    fn without_cache(engine: &mut TextEngine) -> &mut TextEngine {
        engine.cache = TextCache::new();
        engine
    }

    #[test]
    fn cached_results_equal_those_of_an_engine_without_a_cache() {
        let mut cached = TextEngine::new();
        let mut plain = TextEngine::new();
        for text in TEXTS {
            for size in SIZES {
                for weight in WEIGHTS {
                    for (step, width) in WIDTHS.into_iter().enumerate() {
                        let actual = cached.measure(text, size, weight, width);
                        let expected = without_cache(&mut plain).measure(text, size, weight, width);
                        assert!(actual == expected);

                        // Change alignment and break between the measurements and line queries.
                        let align = if step % 2 == 0 {
                            TextAlign::Left
                        } else {
                            TextAlign::Center
                        };
                        let command =
                            text_command(text, size, weight, width.unwrap_or(900.0), align);
                        let actual = scene_of(&mut cached, &command);
                        let expected = scene_of(without_cache(&mut plain), &command);
                        assert_same_scene(&actual, &expected);

                        if step % 3 != 0 {
                            continue;
                        }
                        let actual = cached.line_width(text, size, weight);
                        let expected = without_cache(&mut plain).line_width(text, size, weight);
                        assert!(actual.to_bits() == expected.to_bits());
                        for byte in [0, 1, text.len() / 2, text.len()] {
                            let actual = cached.line_caret_x(text, size, weight, byte);
                            let expected =
                                without_cache(&mut plain).line_caret_x(text, size, weight, byte);
                            assert!(actual.to_bits() == expected.to_bits());
                        }
                        for x in [-1.0, 0.0, 33.0, 10_000.0] {
                            assert!(
                                cached.line_boundary_at(text, size, weight, x)
                                    == without_cache(&mut plain)
                                        .line_boundary_at(text, size, weight, x)
                            );
                        }
                        assert!(
                            cached.line_spans(text, size, weight, 0..text.len())
                                == without_cache(&mut plain).line_spans(
                                    text,
                                    size,
                                    weight,
                                    0..text.len()
                                )
                        );
                        let command = line_command(text, size, weight);
                        let actual = scene_of(&mut cached, &command);
                        let expected = scene_of(without_cache(&mut plain), &command);
                        assert_same_scene(&actual, &expected);
                    }
                }
            }
        }
    }

    #[test]
    fn a_text_is_shaped_once_for_all_widths_uses_and_frames() {
        let mut engine = TextEngine::new();
        let weight = FontWeight::Regular;
        for width in [None, Some(40.0), Some(300.0)] {
            engine.measure("several words here", 16.0, weight, width);
        }
        let draw = text_command("several words here", 16.0, weight, 40.0, TextAlign::Center);
        scene_of(&mut engine, &draw);
        assert_eq!(engine.builds, 1);

        engine.end_frame();
        engine.measure("several words here", 16.0, weight, Some(40.0));
        scene_of(&mut engine, &draw);
        engine.line_width("several words here", 16.0, weight);
        assert_eq!(engine.builds, 1);

        engine.measure("several words here", 16.0, FontWeight::Medium, None);
        assert_eq!(engine.builds, 2);
        engine.measure("several words here", 17.0, weight, None);
        assert_eq!(engine.builds, 3);
    }

    #[test]
    fn end_frame_drops_unused_entries_and_empty_maps_but_keeps_an_idle_cache() {
        let mut engine = TextEngine::new();
        let regular = (16.0_f32.to_bits(), FontWeight::Regular);
        let bold = (16.0_f32.to_bits(), FontWeight::Bold);
        engine.line_width("kept", 16.0, FontWeight::Regular);
        engine.line_width("dropped", 16.0, FontWeight::Regular);
        engine.line_width("bold", 16.0, FontWeight::Bold);
        engine.end_frame();
        assert_eq!(engine.cache.texts, 3);

        engine.line_width("kept", 16.0, FontWeight::Regular);
        engine.end_frame();
        assert!(engine.cache.contains(regular, "kept"));
        assert!(!engine.cache.contains(regular, "dropped"));
        assert!(!engine.cache.contains(bold, "bold"));
        assert_eq!(engine.cache.maps.len(), 1);
        assert_eq!((engine.cache.texts, engine.cache.bytes), (1, 4));

        // Redraws without any text keep everything.
        engine.end_frame();
        engine.end_frame();
        assert!(engine.cache.contains(regular, "kept"));
    }

    #[test]
    fn more_widths_than_the_size_list_holds_still_measure_correctly() {
        let mut engine = TextEngine::new();
        let mut plain = TextEngine::new();
        let text = "a few words that wrap at narrow widths";
        for round in 0..2 {
            for step in 0..(MAX_SIZES + 8) {
                let width = Some(20.0 + step as f32 * 7.0);
                let actual = engine.measure(text, 16.0, FontWeight::Regular, width);
                let expected =
                    without_cache(&mut plain).measure(text, 16.0, FontWeight::Regular, width);
                assert!(actual == expected, "round {round}, step {step}");
                let style = (16.0_f32.to_bits(), FontWeight::Regular);
                let entry = engine.cache.get_mut(style, text).expect("cached");
                assert!(entry.sizes.len() <= MAX_SIZES);
            }
        }
        assert_eq!(engine.builds, 1);
    }

    #[test]
    fn the_text_limit_drops_stale_entries_first_and_clears_otherwise() {
        let mut engine = TextEngine::new();
        engine.cache = TextCache::with_limits(3, 1024);
        let style = (16.0_f32.to_bits(), FontWeight::Regular);
        let width = |engine: &mut TextEngine, text| {
            engine.line_width(text, 16.0, FontWeight::Regular).to_bits()
        };
        let stale = width(&mut engine, "stale");
        width(&mut engine, "old");
        engine.end_frame();
        width(&mut engine, "current");

        width(&mut engine, "next");
        assert!(engine.cache.contains(style, "current"));
        assert!(engine.cache.contains(style, "next"));
        assert!(!engine.cache.contains(style, "stale"));
        assert!(!engine.cache.contains(style, "old"));
        assert_eq!((engine.cache.texts, engine.cache.bytes), (2, 11));

        // Three current entries: nothing is stale, so the cache is cleared.
        width(&mut engine, "third");
        width(&mut engine, "fourth");
        assert_eq!(engine.cache.texts, 1);
        assert!(engine.cache.contains(style, "fourth"));
        assert_eq!(width(&mut engine, "stale"), stale);
    }

    #[test]
    fn the_byte_limit_drops_stale_entries_first_and_admits_one_long_text() {
        let mut engine = TextEngine::new();
        engine.cache = TextCache::with_limits(100, 10);
        let style = (16.0_f32.to_bits(), FontWeight::Regular);
        let width = |engine: &mut TextEngine, text| {
            engine.line_width(text, 16.0, FontWeight::Regular).to_bits()
        };
        width(&mut engine, "aaaa");
        engine.end_frame();
        width(&mut engine, "bbbb");
        width(&mut engine, "cccc");
        assert!(!engine.cache.contains(style, "aaaa"));
        assert!(engine.cache.contains(style, "bbbb"));
        assert_eq!((engine.cache.texts, engine.cache.bytes), (2, 8));

        let long = "much longer than the limit";
        let first = width(&mut engine, long);
        assert_eq!((engine.cache.texts, engine.cache.bytes), (1, long.len()));
        let mut plain = TextEngine::new();
        assert_eq!(first, width(&mut plain, long));
        assert_eq!(width(&mut engine, long), first);

        width(&mut engine, "dddd");
        assert!(!engine.cache.contains(style, long));
        assert_eq!((engine.cache.texts, engine.cache.bytes), (1, 4));
    }
}
