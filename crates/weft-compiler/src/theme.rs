//! Theme token vocabulary, theme declaration checking, and graph-wide token-reference range
//! checking (RFC 0008).

use std::collections::BTreeSet;
use std::fmt::{self, Display};
use std::path::Path;
use std::sync::Arc;

use weft_syntax::{Diagnostic, Document, Rgba8, Span, StyleValue};

use crate::program::{format_path, Theme, ThemeEntry, ThemeId};
use crate::style::PixelRange;
use crate::{record_lowering_error, LoweringError, ThemeScope};

/// Value kind of a theme token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeTokenKind {
    Color,
    Number,
}

/// Typed literal value of one theme token.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ThemeTokenValue {
    Color(Rgba8),
    Number(f32),
}

/// One of the 15 fixed M3b theme tokens (RFC 0008).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThemeToken {
    WindowBg,
    Text,
    ButtonBg,
    ButtonHoverBg,
    ButtonPressedBg,
    Surface,
    Muted,
    Accent,
    OnAccent,
    Border,
    Danger,
    Gap,
    ButtonPadding,
    FontSize,
    ButtonRadius,
}

/// Static specification of one theme token: name, kind, range (for numeric tokens) and built-in
/// value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeTokenSpec {
    pub token: ThemeToken,
    pub name: &'static str,
    pub kind: ThemeTokenKind,
    pub range: Option<PixelRange>,
    pub default_value: ThemeTokenValue,
}

/// Single source of truth for the 15 theme tokens of RFC 0008 and their built-in values.
pub const THEME_TOKENS: &[ThemeTokenSpec] = &[
    ThemeTokenSpec {
        token: ThemeToken::WindowBg,
        name: "window_bg",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0x18, 0x18, 0x18, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::Text,
        name: "text",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0xff, 0xff, 0xff, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::ButtonBg,
        name: "button_bg",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0x50, 0x50, 0x50, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::ButtonHoverBg,
        name: "button_hover_bg",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0x60, 0x60, 0x60, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::ButtonPressedBg,
        name: "button_pressed_bg",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0x40, 0x40, 0x40, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::Surface,
        name: "surface",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0x24, 0x24, 0x24, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::Muted,
        name: "muted",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0xa3, 0xa3, 0xa3, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::Accent,
        name: "accent",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0x3b, 0x82, 0xf6, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::OnAccent,
        name: "on_accent",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0xff, 0xff, 0xff, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::Border,
        name: "border",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0x3a, 0x3a, 0x3a, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::Danger,
        name: "danger",
        kind: ThemeTokenKind::Color,
        range: None,
        default_value: ThemeTokenValue::Color(Rgba8([0xef, 0x44, 0x44, 0xff])),
    },
    ThemeTokenSpec {
        token: ThemeToken::Gap,
        name: "gap",
        kind: ThemeTokenKind::Number,
        range: Some(PixelRange::Dimension),
        default_value: ThemeTokenValue::Number(10.0),
    },
    ThemeTokenSpec {
        token: ThemeToken::ButtonPadding,
        name: "button_padding",
        kind: ThemeTokenKind::Number,
        range: Some(PixelRange::Dimension),
        default_value: ThemeTokenValue::Number(8.0),
    },
    ThemeTokenSpec {
        token: ThemeToken::FontSize,
        name: "font_size",
        kind: ThemeTokenKind::Number,
        range: Some(PixelRange::FontSize),
        default_value: ThemeTokenValue::Number(16.0),
    },
    ThemeTokenSpec {
        token: ThemeToken::ButtonRadius,
        name: "button_radius",
        kind: ThemeTokenKind::Number,
        range: Some(PixelRange::Dimension),
        default_value: ThemeTokenValue::Number(0.0),
    },
];

impl ThemeToken {
    pub(crate) const NUMBER_TOKENS: [Self; 4] = [
        Self::Gap,
        Self::ButtonPadding,
        Self::FontSize,
        Self::ButtonRadius,
    ];

    /// Look up a theme token by its `.wf` name.
    pub fn from_name(name: &str) -> Option<Self> {
        THEME_TOKENS
            .iter()
            .find(|spec| spec.name == name)
            .map(|spec| spec.token)
    }

    pub const fn spec(self) -> &'static ThemeTokenSpec {
        &THEME_TOKENS[self as usize]
    }

    pub const fn name(self) -> &'static str {
        self.spec().name
    }

    pub const fn kind(self) -> ThemeTokenKind {
        self.spec().kind
    }

    pub const fn range(self) -> Option<PixelRange> {
        self.spec().range
    }

    pub const fn default_value(self) -> ThemeTokenValue {
        self.spec().default_value
    }

    pub(crate) const fn number_index(self) -> Option<usize> {
        match self {
            Self::Gap => Some(0),
            Self::ButtonPadding => Some(1),
            Self::FontSize => Some(2),
            Self::ButtonRadius => Some(3),
            Self::WindowBg
            | Self::Text
            | Self::ButtonBg
            | Self::ButtonHoverBg
            | Self::ButtonPressedBg
            | Self::Surface
            | Self::Muted
            | Self::Accent
            | Self::OnAccent
            | Self::Border
            | Self::Danger => None,
        }
    }

    pub(crate) const fn default_f64(self) -> Option<f64> {
        match self {
            Self::Gap => Some(10.0),
            Self::ButtonPadding => Some(8.0),
            Self::FontSize => Some(16.0),
            Self::ButtonRadius => Some(0.0),
            Self::WindowBg
            | Self::Text
            | Self::ButtonBg
            | Self::ButtonHoverBg
            | Self::ButtonPressedBg
            | Self::Surface
            | Self::Muted
            | Self::Accent
            | Self::OnAccent
            | Self::Border
            | Self::Danger => None,
        }
    }
}

impl Display for ThemeToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Complete resolved values for every token of one theme (built-in defaults with any declared
/// overrides applied).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeValues {
    pub window_bg: Rgba8,
    pub text: Rgba8,
    pub button_bg: Rgba8,
    pub button_hover_bg: Rgba8,
    pub button_pressed_bg: Rgba8,
    pub surface: Rgba8,
    pub muted: Rgba8,
    pub accent: Rgba8,
    pub on_accent: Rgba8,
    pub border: Rgba8,
    pub danger: Rgba8,
    pub gap: f32,
    pub button_padding: f32,
    pub font_size: f32,
    pub button_radius: f32,
}

impl ThemeValues {
    /// Values of the built-in theme (RFC 0008 Tokens).
    pub const BUILTIN: Self = Self {
        window_bg: Rgba8([0x18, 0x18, 0x18, 0xff]),
        text: Rgba8([0xff, 0xff, 0xff, 0xff]),
        button_bg: Rgba8([0x50, 0x50, 0x50, 0xff]),
        button_hover_bg: Rgba8([0x60, 0x60, 0x60, 0xff]),
        button_pressed_bg: Rgba8([0x40, 0x40, 0x40, 0xff]),
        surface: Rgba8([0x24, 0x24, 0x24, 0xff]),
        muted: Rgba8([0xa3, 0xa3, 0xa3, 0xff]),
        accent: Rgba8([0x3b, 0x82, 0xf6, 0xff]),
        on_accent: Rgba8([0xff, 0xff, 0xff, 0xff]),
        border: Rgba8([0x3a, 0x3a, 0x3a, 0xff]),
        danger: Rgba8([0xef, 0x44, 0x44, 0xff]),
        gap: 10.0,
        button_padding: 8.0,
        font_size: 16.0,
        button_radius: 0.0,
    };

    /// Resolve a color token against this theme, or `None` for a numeric token.
    pub const fn color(&self, token: ThemeToken) -> Option<Rgba8> {
        match token {
            ThemeToken::WindowBg => Some(self.window_bg),
            ThemeToken::Text => Some(self.text),
            ThemeToken::ButtonBg => Some(self.button_bg),
            ThemeToken::ButtonHoverBg => Some(self.button_hover_bg),
            ThemeToken::ButtonPressedBg => Some(self.button_pressed_bg),
            ThemeToken::Surface => Some(self.surface),
            ThemeToken::Muted => Some(self.muted),
            ThemeToken::Accent => Some(self.accent),
            ThemeToken::OnAccent => Some(self.on_accent),
            ThemeToken::Border => Some(self.border),
            ThemeToken::Danger => Some(self.danger),
            ThemeToken::Gap
            | ThemeToken::ButtonPadding
            | ThemeToken::FontSize
            | ThemeToken::ButtonRadius => None,
        }
    }

    /// Resolve a numeric token against this theme, or `None` for a color token.
    pub const fn number(&self, token: ThemeToken) -> Option<f32> {
        match token {
            ThemeToken::Gap => Some(self.gap),
            ThemeToken::ButtonPadding => Some(self.button_padding),
            ThemeToken::FontSize => Some(self.font_size),
            ThemeToken::ButtonRadius => Some(self.button_radius),
            ThemeToken::WindowBg
            | ThemeToken::Text
            | ThemeToken::ButtonBg
            | ThemeToken::ButtonHoverBg
            | ThemeToken::ButtonPressedBg
            | ThemeToken::Surface
            | ThemeToken::Muted
            | ThemeToken::Accent
            | ThemeToken::OnAccent
            | ThemeToken::Border
            | ThemeToken::Danger => None,
        }
    }

    pub(crate) fn set(&mut self, token: ThemeToken, value: ThemeTokenValue) {
        match (token, value) {
            (ThemeToken::WindowBg, ThemeTokenValue::Color(c)) => self.window_bg = c,
            (ThemeToken::Text, ThemeTokenValue::Color(c)) => self.text = c,
            (ThemeToken::ButtonBg, ThemeTokenValue::Color(c)) => self.button_bg = c,
            (ThemeToken::ButtonHoverBg, ThemeTokenValue::Color(c)) => self.button_hover_bg = c,
            (ThemeToken::ButtonPressedBg, ThemeTokenValue::Color(c)) => self.button_pressed_bg = c,
            (ThemeToken::Surface, ThemeTokenValue::Color(c)) => self.surface = c,
            (ThemeToken::Muted, ThemeTokenValue::Color(c)) => self.muted = c,
            (ThemeToken::Accent, ThemeTokenValue::Color(c)) => self.accent = c,
            (ThemeToken::OnAccent, ThemeTokenValue::Color(c)) => self.on_accent = c,
            (ThemeToken::Border, ThemeTokenValue::Color(c)) => self.border = c,
            (ThemeToken::Danger, ThemeTokenValue::Color(c)) => self.danger = c,
            (ThemeToken::Gap, ThemeTokenValue::Number(n)) => self.gap = n,
            (ThemeToken::ButtonPadding, ThemeTokenValue::Number(n)) => self.button_padding = n,
            (ThemeToken::FontSize, ThemeTokenValue::Number(n)) => self.font_size = n,
            (ThemeToken::ButtonRadius, ThemeTokenValue::Number(n)) => self.button_radius = n,
            _ => unreachable!("theme entry kind was validated before storing"),
        }
    }
}

impl Default for ThemeValues {
    fn default() -> Self {
        Self::BUILTIN
    }
}

/// Written numeric token values of one declared theme, kept as `f64` for graph-wide
/// token-reference range checking (RFC 0008).
#[derive(Debug, Clone)]
pub(crate) struct ThemeRangeRecord {
    pub(crate) name: String,
    pub(crate) slash_path: String,
    pub(crate) has_file: bool,
    pub(crate) source_order: usize,
    pub(crate) numbers: [Option<f64>; 4],
}

/// One numeric token reference in a style declaration or element modifier, checked against every
/// theme of the graph once all reachable modules have been compiled.
#[derive(Debug, Clone)]
pub(crate) struct TokenRangeRef {
    pub(crate) token: ThemeToken,
    pub(crate) range: PixelRange,
    pub(crate) span: Span,
    pub(crate) file: Option<Arc<Path>>,
}

/// Validate and lower every `theme` declaration in `document`, updating `theme_scope`,
/// `lowered_themes` and `range_records`. Returns the local themes bound in this file's namespace
/// for its module export table.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_themes(
    document: &Document,
    file: Option<&Arc<Path>>,
    theme_scope: &mut ThemeScope,
    lowered_themes: &mut Vec<Theme>,
    range_records: &mut Vec<ThemeRangeRecord>,
    next_theme_id: &mut usize,
    lowering_error: &mut Option<LoweringError>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<(Arc<str>, ThemeId)> {
    let slash_path = file
        .map(|p| format_path(p).into_owned())
        .unwrap_or_default();
    let has_file = file.is_some();
    let mut local_themes = Vec::new();
    for (source_order, decl) in document.themes.iter().enumerate() {
        let id = ThemeId::new(*next_theme_id);
        *next_theme_id += 1;

        let mut seen = BTreeSet::new();
        let mut entries = Vec::with_capacity(decl.entries.len());
        let mut values = ThemeValues::BUILTIN;
        let mut numbers = [None; 4];
        let mut decl_ok = true;

        for entry in &decl.entries {
            let Some(token) = ThemeToken::from_name(&entry.name) else {
                diagnostics.push(Diagnostic::coded(
                    "theme.token",
                    format!("unknown theme token `{}`", entry.name),
                    entry.name_span,
                ));
                decl_ok = false;
                continue;
            };
            let is_dup = !seen.insert(token);
            if is_dup {
                diagnostics.push(Diagnostic::coded(
                    "name.duplicate",
                    format!("duplicate token `{}` in theme `{}`", entry.name, decl.name),
                    entry.span,
                ));
                decl_ok = false;
            }
            match (token.kind(), &entry.value) {
                (_, StyleValue::Error) => {
                    decl_ok = false;
                }
                (ThemeTokenKind::Color, StyleValue::Color(rgba)) => {
                    if !is_dup {
                        let value = ThemeTokenValue::Color(*rgba);
                        values.set(token, value);
                        entries.push(ThemeEntry::new(token, value, entry.span));
                    }
                }
                (ThemeTokenKind::Color, _) => {
                    diagnostics.push(Diagnostic::coded(
                        "style.signature",
                        format!("theme token `{}` expects one hex color", entry.name),
                        entry.span,
                    ));
                    decl_ok = false;
                }
                (ThemeTokenKind::Number, StyleValue::Number(raw)) => {
                    let range = token.range().expect("number token has range");
                    match range.check(*raw) {
                        Ok(px) => {
                            if !is_dup {
                                let value = ThemeTokenValue::Number(px);
                                values.set(token, value);
                                entries.push(ThemeEntry::new(token, value, entry.span));
                                if let Some(idx) = token.number_index() {
                                    numbers[idx] = Some(*raw);
                                }
                            }
                        }
                        Err(err) => {
                            diagnostics.push(Diagnostic::coded(
                                "style.value",
                                format!("theme token `{}`: {err}", entry.name),
                                entry.span,
                            ));
                            decl_ok = false;
                        }
                    }
                }
                (ThemeTokenKind::Number, _) => {
                    diagnostics.push(Diagnostic::coded(
                        "style.signature",
                        format!("theme token `{}` expects one number", entry.name),
                        entry.span,
                    ));
                    decl_ok = false;
                }
            }
        }

        range_records.push(ThemeRangeRecord {
            name: decl.name.clone(),
            slash_path: slash_path.clone(),
            has_file,
            source_order,
            numbers,
        });

        if !theme_scope.contains_key(decl.name.as_str()) {
            let key: Arc<str> = Arc::from(decl.name.as_str());
            theme_scope.insert(Arc::clone(&key), Some(id));
            local_themes.push((key, id));
        }

        if decl_ok {
            lowered_themes.push(Theme::new(
                id,
                decl.name.clone(),
                file.cloned(),
                decl.public,
                entries,
                values,
                decl.span,
            ));
        } else {
            record_lowering_error(
                lowering_error,
                format!("failed to lower theme `{}`", decl.name),
                decl.span,
            );
        }
    }
    local_themes
}

/// Check every recorded numeric token reference against the built-in theme and every declared
/// theme of the graph on their written `f64` values (RFC 0008 Token references).
///
/// The first offending theme per `(token, range)` is computed once: the built-in theme first,
/// then declared themes ordered by root-relative path with `/` separators and source order.
pub(crate) fn check_token_ranges(
    themes: &[ThemeRangeRecord],
    refs: &[TokenRangeRef],
    diagnostics: &mut Vec<Diagnostic>,
) {
    if refs.is_empty() {
        return;
    }

    let mut order: Vec<usize> = (0..themes.len()).collect();
    order.sort_by(|&a, &b| {
        themes[a]
            .slash_path
            .cmp(&themes[b].slash_path)
            .then_with(|| themes[a].source_order.cmp(&themes[b].source_order))
    });

    const RANGES: [PixelRange; 3] = [
        PixelRange::Dimension,
        PixelRange::Factor,
        PixelRange::FontSize,
    ];
    let range_index = |range: PixelRange| match range {
        PixelRange::Dimension => 0,
        PixelRange::Factor => 1,
        PixelRange::FontSize => 2,
    };

    struct RangeOffender {
        theme_label: String,
        raw: f64,
        range_err: &'static str,
    }

    let mut offenders: [[Option<RangeOffender>; 3]; 4] = Default::default();
    for (t_idx, token) in ThemeToken::NUMBER_TOKENS.iter().enumerate() {
        let builtin_val = token.default_f64().expect("numeric token has f64 default");
        for (r_idx, range) in RANGES.iter().enumerate() {
            if let Err(err) = range.check(builtin_val) {
                offenders[t_idx][r_idx] = Some(RangeOffender {
                    theme_label: "built-in theme".to_string(),
                    raw: builtin_val,
                    range_err: err,
                });
                continue;
            }
            for &theme_idx in &order {
                let theme = &themes[theme_idx];
                if let Some(raw) = theme.numbers[t_idx] {
                    if let Err(err) = range.check(raw) {
                        let label = if theme.has_file {
                            format!("theme `{}` ({})", theme.name, theme.slash_path)
                        } else {
                            format!("theme `{}`", theme.name)
                        };
                        offenders[t_idx][r_idx] = Some(RangeOffender {
                            theme_label: label,
                            raw,
                            range_err: err,
                        });
                        break;
                    }
                }
            }
        }
    }

    for token_ref in refs {
        let Some(t_idx) = token_ref.token.number_index() else {
            continue;
        };
        let r_idx = range_index(token_ref.range);
        if let Some(offender) = &offenders[t_idx][r_idx] {
            let shown = if offender.raw == 0.0 {
                0.0
            } else {
                offender.raw
            };
            let mut diag = Diagnostic::coded(
                "style.value",
                format!(
                    "token `theme.{}` has value {shown} in {}: {}",
                    token_ref.token.name(),
                    offender.theme_label,
                    offender.range_err,
                ),
                token_ref.span,
            );
            diag.file = token_ref.file.clone();
            diagnostics.push(diag);
        }
    }
}
