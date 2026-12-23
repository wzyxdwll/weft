use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use weft_syntax::{
    Diagnostic, Document, ElementNode, Expr, ExprKind, Node, Rgba8, SlotNodeKind, Span, StyleEntry,
    StyleValue,
};

use crate::theme::{ThemeToken, ThemeTokenKind, TokenRangeRef};
use crate::{lookup_builtin_element, BuiltinElement, Number};

pub const MAX_LAYOUT_DIM: f64 = 1_000_000.0;
pub const MAX_FONT_SIZE: f64 = 10_000.0;

/// Static color literal or theme token reference in a flattened style slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleColor {
    Literal(Rgba8),
    Token(ThemeToken),
}

/// Static numeric literal or theme token reference in a flattened style slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StyleNumber {
    Literal(f32),
    Token(ThemeToken),
}

/// Static styles use pixels or theme tokens. M1 numeric expressions refer to their node's named argument.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StyleLength {
    Px(f32),
    Token(ThemeToken),
    Argument(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleWeight {
    Regular,
    Medium,
    Bold,
}

impl StyleWeight {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Medium => "medium",
            Self::Bold => "bold",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: StyleNumber,
    pub color: StyleColor,
}

/// The most colors a gradient takes (RFC 0014).
pub const MAX_GRADIENT_COLORS: usize = 8;

/// The fixed value of the unused color places of a [`StyleGradient`], so that equality compares
/// what is visible.
const UNUSED_COLOR: StyleColor = StyleColor::Literal(Rgba8([0; 4]));

/// Shape of a [`StyleGradient`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StyleGradientKind {
    /// `linear(angle, ...)`, with the angle in CSS degrees.
    Linear { angle: StyleNumber },
    /// `radial(...)`.
    Radial,
}

/// A gradient of 2 to [`MAX_GRADIENT_COLORS`] evenly spaced colors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StyleGradient {
    kind: StyleGradientKind,
    colors: [StyleColor; MAX_GRADIENT_COLORS],
    len: u8,
}

impl StyleGradient {
    /// `colors` holds at most [`MAX_GRADIENT_COLORS`] entries.
    fn new(kind: StyleGradientKind, colors: impl Iterator<Item = StyleColor>) -> Self {
        let mut gradient = Self {
            kind,
            colors: [UNUSED_COLOR; MAX_GRADIENT_COLORS],
            len: 0,
        };
        for (place, color) in gradient.colors.iter_mut().zip(colors) {
            *place = color;
            gradient.len += 1;
        }
        gradient
    }

    pub const fn kind(&self) -> StyleGradientKind {
        self.kind
    }

    /// The colors from first to last.
    pub fn colors(&self) -> &[StyleColor] {
        &self.colors[..usize::from(self.len)]
    }
}

/// What a background slot holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StyleFill {
    Color(StyleColor),
    Gradient(StyleGradient),
}

impl From<StyleColor> for StyleFill {
    fn from(color: StyleColor) -> Self {
        Self::Color(color)
    }
}

/// `shadow: (x, y, blur, color)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StyleShadow {
    pub x: StyleNumber,
    pub y: StyleNumber,
    pub blur: StyleNumber,
    pub color: StyleColor,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ResolvedStyle {
    pub padding_x: Option<StyleLength>,
    pub padding_y: Option<StyleLength>,
    pub width: Option<StyleLength>,
    pub height: Option<StyleLength>,
    pub bg: Option<StyleFill>,
    pub hover_bg: Option<StyleFill>,
    pub radius: Option<StyleNumber>,
    pub border: Option<Border>,
    pub size: Option<StyleLength>,
    pub weight: Option<StyleWeight>,
    pub color: Option<StyleColor>,
    pub grow: Option<StyleNumber>,
    pub shrink: Option<StyleNumber>,
    pub min_width: Option<StyleNumber>,
    pub max_width: Option<StyleNumber>,
    pub min_height: Option<StyleNumber>,
    pub max_height: Option<StyleNumber>,
    pub opacity: Option<StyleNumber>,
    pub clip: Option<bool>,
    pub shadow: Option<StyleShadow>,
}

impl ResolvedStyle {
    pub(crate) fn overlay(&mut self, next: Self) {
        self.padding_x = next.padding_x.or(self.padding_x);
        self.padding_y = next.padding_y.or(self.padding_y);
        self.width = next.width.or(self.width);
        self.height = next.height.or(self.height);
        self.bg = next.bg.or(self.bg);
        self.hover_bg = next.hover_bg.or(self.hover_bg);
        self.radius = next.radius.or(self.radius);
        self.border = next.border.or(self.border);
        self.size = next.size.or(self.size);
        self.weight = next.weight.or(self.weight);
        self.color = next.color.or(self.color);
        self.grow = next.grow.or(self.grow);
        self.shrink = next.shrink.or(self.shrink);
        self.min_width = next.min_width.or(self.min_width);
        self.max_width = next.max_width.or(self.max_width);
        self.min_height = next.min_height.or(self.min_height);
        self.max_height = next.max_height.or(self.max_height);
        self.opacity = next.opacity.or(self.opacity);
        self.clip = next.clip.or(self.clip);
        self.shadow = next.shadow.or(self.shadow);
    }
}

pub type StyleTable = BTreeMap<Arc<str>, ResolvedStyle>;

/// One independently writable slot of a flattened style. Uniform padding writes two slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyleProperty(&'static str);

impl StyleProperty {
    pub fn parse(name: &str) -> Option<Self> {
        let name = if name == "bold" { "weight" } else { name };
        [
            "padding_x",
            "padding_y",
            "width",
            "height",
            "bg",
            "hover_bg",
            "radius",
            "border",
            "size",
            "weight",
            "color",
            "grow",
            "shrink",
            "min_width",
            "max_width",
            "min_height",
            "max_height",
            "opacity",
            "clip",
            "shadow",
        ]
        .into_iter()
        .find(|&slot| slot == name)
        .map(Self)
    }

    pub fn name(self) -> &'static str {
        self.0
    }

    fn written_by(self, name: &str) -> bool {
        self.0 == name
            || matches!(
                (self.0, name),
                ("padding_x" | "padding_y", "padding") | ("weight", "bold")
            )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleSource {
    pub file: Arc<Path>,
    pub span: Span,
    /// Owning style definition, or None for a write on the element itself.
    pub definition: Option<Arc<str>>,
    pub kind: &'static str,
}

/// Which branch of one conditional `.use(...)` layer was selected when preparing a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleBranchSelection {
    /// The `if` (`0`) or `else if` (`1`, ...) branch at this index matched.
    Branch(usize),
    /// No branch matched and the `else` block applied.
    Else,
    /// No branch matched and there was no `else` block.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StyleSourceCandidate {
    /// `None` for an unconditional write; `Some((layer, selection))` for a conditional branch.
    condition: Option<(usize, StyleBranchSelection)>,
    source: StyleSource,
}

type ElementSourceMap = BTreeMap<(usize, usize), Vec<StyleSourceCandidate>>;

/// Winning [`StyleSource`] writers for one [`StyleProperty`] across every built-in element of
/// every component in a validated module graph, keyed by each element's normalized root-relative
/// file path and source [`Span`].
///
/// Empty when the analyzed project has diagnostics; elements whose property uses an implicit
/// default have no entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StyleSources {
    entries: BTreeMap<Arc<Path>, ElementSourceMap>,
}

impl StyleSources {
    fn insert(&mut self, file: &Arc<Path>, span: Span, candidates: Vec<StyleSourceCandidate>) {
        if candidates.is_empty() {
            return;
        }
        self.entries
            .entry(Arc::clone(file))
            .or_default()
            .insert((span.start, span.end), candidates);
    }

    /// Look up the winning writer for the element at `span` in root-relative `file`, assuming no
    /// conditional `.use(...)` layers are selected.
    pub fn get(&self, file: &Path, span: Span) -> Option<&StyleSource> {
        self.get_for_selection(file, span, &[])
    }

    /// Look up the winning writer for the element at `span` in root-relative `file` given the
    /// per-layer selections captured in a prepared frame.
    pub fn get_for_selection(
        &self,
        file: &Path,
        span: Span,
        selection: &[StyleBranchSelection],
    ) -> Option<&StyleSource> {
        let candidates = self.entries.get(file)?.get(&(span.start, span.end))?;
        candidates.iter().find_map(|cand| match cand.condition {
            None => Some(&cand.source),
            Some((layer, expected)) => {
                (selection.get(layer) == Some(&expected)).then_some(&cand.source)
            }
        })
    }

    /// Returns `true` when no element in the graph has a recorded writer.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Constructed only for an explicit query. A shared ancestor costs one source record per
/// binding, independent of the number of paths to it.
pub(crate) struct StyleTrace {
    pub property: StyleProperty,
    pub file: Arc<Path>,
    pub names: BTreeMap<Arc<str>, StyleSource>,
}

impl StyleTrace {
    fn entry_source(
        &self,
        entry: &StyleEntry,
        definition: Option<&Arc<str>>,
    ) -> Option<StyleSource> {
        if let ("use", [StyleValue::Name(name)]) = (entry.name.as_str(), entry.args.as_slice()) {
            return self.names.get(name.as_str()).cloned();
        }
        self.property.written_by(&entry.name).then(|| StyleSource {
            file: self.file.clone(),
            span: entry.span,
            definition: definition.cloned(),
            kind: if definition.is_some() {
                "definition"
            } else {
                "modifier"
            },
        })
    }

    fn entries(
        &self,
        entries: &[StyleEntry],
        definition: Option<&Arc<str>>,
    ) -> Option<StyleSource> {
        entries
            .iter()
            .rev()
            .find_map(|entry| self.entry_source(entry, definition))
    }

    fn on_element(&self, node: &ElementNode) -> Vec<StyleSourceCandidate> {
        let mut candidates = Vec::new();
        let mut layer_index = node
            .modifiers
            .iter()
            .filter(|entry| {
                matches!(
                    (entry.name.as_str(), entry.args.as_slice()),
                    ("use", [StyleValue::If(_)])
                )
            })
            .count();

        for entry in node.modifiers.iter().rev() {
            if let ("use", [StyleValue::If(if_style)]) =
                (entry.name.as_str(), entry.args.as_slice())
            {
                layer_index -= 1;
                let mut all_branches_write = if_style.else_style.is_some();
                for (branch_idx, branch) in if_style.branches.iter().enumerate() {
                    if let Some(source) = self.names.get(branch.style.as_str()).cloned() {
                        candidates.push(StyleSourceCandidate {
                            condition: Some((
                                layer_index,
                                StyleBranchSelection::Branch(branch_idx),
                            )),
                            source,
                        });
                    } else {
                        all_branches_write = false;
                    }
                }
                if let Some((else_name, _)) = &if_style.else_style {
                    if let Some(source) = self.names.get(else_name.as_str()).cloned() {
                        candidates.push(StyleSourceCandidate {
                            condition: Some((layer_index, StyleBranchSelection::Else)),
                            source,
                        });
                    } else {
                        all_branches_write = false;
                    }
                }
                if all_branches_write {
                    return candidates;
                }
                continue;
            }
            if let Some(source) = self.entry_source(entry, None) {
                candidates.push(StyleSourceCandidate {
                    condition: None,
                    source,
                });
                return candidates;
            }
        }

        if let Some(arg) = node
            .named_args
            .iter()
            .rev()
            .find(|a| self.property.written_by(&a.name))
        {
            candidates.push(StyleSourceCandidate {
                condition: None,
                source: StyleSource {
                    file: self.file.clone(),
                    span: arg.span,
                    definition: None,
                    kind: "argument",
                },
            });
        }
        candidates
    }

    /// Record the winning writer for every built-in element in `document`, descending through
    /// element children, default content of component invocations, named slot providers, and
    /// control-flow branches and loop bodies.
    pub fn collect_document(&self, document: &Document, out: &mut StyleSources) {
        let mut stack: Vec<&Node> = Vec::new();
        for component in &document.components {
            stack.extend(component.view.iter().rev());
            while let Some(node) = stack.pop() {
                match node {
                    Node::Element(el) => {
                        if lookup_builtin_element(&el.tag).is_some() {
                            let candidates = self.on_element(el);
                            out.insert(&self.file, el.span, candidates);
                        }
                        stack.extend(el.children.iter().rev());
                    }
                    Node::Slot(slot) => {
                        if let SlotNodeKind::Provider { children, .. } = &slot.kind {
                            stack.extend(children.iter().rev());
                        }
                    }
                    Node::If(if_node) => {
                        if let Some(else_children) = &if_node.else_children {
                            stack.extend(else_children.iter().rev());
                        }
                        for branch in if_node.branches.iter().rev() {
                            stack.extend(branch.children.iter().rev());
                        }
                    }
                    Node::For(for_node) => {
                        stack.extend(for_node.children.iter().rev());
                    }
                }
            }
        }
    }
}

/// Dependency-first postorder. Report each gray edge at its reference, including self-edges.
pub(crate) fn dependency_order(
    edges: &[Vec<(usize, Span)>],
    mut cycle: impl FnMut(usize, Span),
) -> Vec<usize> {
    let mut state = vec![0; edges.len()];
    let mut order = Vec::with_capacity(edges.len());
    let mut stack = Vec::new();
    for root in 0..edges.len() {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        stack.push((root, 0));
        while let Some((node, cursor)) = stack.last_mut() {
            if let Some(&(child, span)) = edges[*node].get(*cursor) {
                *cursor += 1;
                match state[child] {
                    0 => {
                        state[child] = 1;
                        stack.push((child, 0));
                    }
                    1 => cycle(*node, span),
                    _ => {}
                }
            } else {
                state[*node] = 2;
                order.push(*node);
                stack.pop();
            }
        }
    }
    order
}

pub(crate) fn resolve_definitions(
    document: &Document,
    mut scope: StyleTable,
    file: Option<&Arc<Path>>,
    token_refs: &mut Vec<TokenRangeRef>,
    diagnostics: &mut Vec<Diagnostic>,
    mut trace: Option<&mut StyleTrace>,
) -> StyleTable {
    let mut ids = BTreeMap::new();
    for (i, decl) in document.styles.iter().enumerate() {
        if scope.contains_key(decl.name.as_str()) || ids.contains_key(decl.name.as_str()) {
            diagnostics.push(Diagnostic::coded(
                "style.duplicate",
                format!("duplicate style binding `{}`", decl.name),
                decl.span,
            ));
        } else {
            ids.insert(decl.name.as_str(), i);
        }
    }
    let edges: Vec<_> = document
        .styles
        .iter()
        .map(|decl| {
            decl.entries
                .iter()
                .filter_map(|e| match (e.name.as_str(), e.args.as_slice()) {
                    ("use", [StyleValue::Name(name)]) => {
                        ids.get(name.as_str()).map(|&i| (i, e.span))
                    }
                    _ => None,
                })
                .collect()
        })
        .collect();
    let order = dependency_order(&edges, |_, span| {
        diagnostics.push(Diagnostic::coded(
            "style.cycle",
            "circular style inheritance",
            span,
        ));
    });
    // Reserve local names so a diagnosed cycle does not also appear as an unknown name.
    for &name in ids.keys() {
        scope.insert(Arc::from(name), ResolvedStyle::default());
    }
    for i in order {
        let decl = &document.styles[i];
        let mut style = ResolvedStyle::default();
        for e in &decl.entries {
            let patch = property(e, &scope, false, file, token_refs, diagnostics);
            style.overlay(patch);
        }
        if ids.get(decl.name.as_str()) == Some(&i) {
            *scope
                .get_mut(decl.name.as_str())
                .expect("reserved local style") = style;
            if let Some(trace) = trace.as_deref_mut() {
                let (name, _) = scope
                    .get_key_value(decl.name.as_str())
                    .expect("reserved local style");
                if let Some(source) = trace.entries(&decl.entries, Some(name)) {
                    trace.names.insert(name.clone(), source);
                }
            }
        }
    }
    scope
}

/// Declares [`PixelRange`] and the list of all its variants from one list.
macro_rules! pixel_ranges {
    ($($range:ident),+) => {
        /// The bounds match the native layout and font engines, including narrowing underflow.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum PixelRange {
            $($range),+
        }

        impl PixelRange {
            /// Every range, in the order of the variants.
            pub(crate) const ALL: &'static [Self] = &[$(Self::$range),+];
        }
    };
}

pixel_ranges!(
    Dimension,
    Factor,
    FontSize,
    Opacity,
    Angle,
    ShadowOffset,
    ShadowBlur
);

impl PixelRange {
    pub fn check(self, value: f64) -> Result<f32, &'static str> {
        let px = if value == 0.0 { 0.0 } else { value as f32 };
        match self {
            Self::Dimension | Self::Factor if (0.0..=MAX_LAYOUT_DIM).contains(&value) => Ok(px),
            Self::FontSize if px > 0.0 && value <= MAX_FONT_SIZE => Ok(px),
            Self::Opacity if (0.0..=1.0).contains(&value) => Ok(px),
            Self::Angle if (-360.0..=360.0).contains(&value) => Ok(px),
            Self::ShadowOffset if (-1000.0..=1000.0).contains(&value) => Ok(px),
            Self::ShadowBlur if (0.0..=200.0).contains(&value) => Ok(px),
            Self::Dimension => Err("dimension must be finite and in [0, 1000000]"),
            Self::Factor => Err("flex factor must be finite and in [0, 1000000]"),
            Self::FontSize => {
                Err("font size must be in (0, 10000] and representable as positive f32")
            }
            Self::Opacity => Err("opacity must be in [0, 1]"),
            Self::Angle => Err("gradient angle must be in [-360, 360] degrees"),
            Self::ShadowOffset => Err("shadow offset must be in [-1000, 1000]"),
            Self::ShadowBlur => Err("shadow blur must be in [0, 200]"),
        }
    }
    fn for_property(name: &str) -> Self {
        match name {
            "size" => Self::FontSize,
            "grow" | "shrink" => Self::Factor,
            _ => Self::Dimension,
        }
    }
}

fn check_color_token(
    name: &str,
    span: Span,
    property_name: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ThemeToken> {
    let Some(token) = ThemeToken::from_name(name) else {
        diagnostics.push(Diagnostic::coded(
            "theme.token",
            format!("unknown theme token `{name}`"),
            span,
        ));
        return None;
    };
    if token.kind() != ThemeTokenKind::Color {
        diagnostics.push(Diagnostic::coded(
            "style.signature",
            format!(
                "style property `{property_name}` expects a color token, found number token `theme.{name}`"
            ),
            span,
        ));
        return None;
    }
    Some(token)
}

fn check_number_token(
    name: &str,
    span: Span,
    property_name: &str,
    range: PixelRange,
    file: Option<&Arc<Path>>,
    token_refs: &mut Vec<TokenRangeRef>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ThemeToken> {
    let Some(token) = ThemeToken::from_name(name) else {
        diagnostics.push(Diagnostic::coded(
            "theme.token",
            format!("unknown theme token `{name}`"),
            span,
        ));
        return None;
    };
    if token.kind() != ThemeTokenKind::Number {
        diagnostics.push(Diagnostic::coded(
            "style.signature",
            format!(
                "style property `{property_name}` expects a number token, found color token `theme.{name}`"
            ),
            span,
        ));
        return None;
    }
    token_refs.push(TokenRangeRef {
        token,
        range,
        span,
        file: file.cloned(),
    });
    Some(token)
}

fn write_number(style: &mut ResolvedStyle, name: &str, value: StyleNumber) {
    match name {
        "radius" => style.radius = Some(value),
        "grow" => style.grow = Some(value),
        "shrink" => style.shrink = Some(value),
        "min_width" => style.min_width = Some(value),
        "max_width" => style.max_width = Some(value),
        "min_height" => style.min_height = Some(value),
        "max_height" => style.max_height = Some(value),
        _ => unreachable!("static numeric style property"),
    }
}

fn write_color(style: &mut ResolvedStyle, name: &str, value: StyleColor) {
    match name {
        "bg" => style.bg = Some(value.into()),
        "hover_bg" => style.hover_bg = Some(value.into()),
        "color" => style.color = Some(value),
        _ => unreachable!("color style property"),
    }
}

fn is_number(value: &StyleValue) -> bool {
    matches!(value, StyleValue::Number(_) | StyleValue::Token { .. })
}

fn is_color(value: &StyleValue) -> bool {
    matches!(value, StyleValue::Color(_) | StyleValue::Token { .. })
}

/// Where a property's arguments are checked.
struct ArgumentContext<'a> {
    property_name: &'a str,
    span: Span,
    file: Option<&'a Arc<Path>>,
    token_refs: &'a mut Vec<TokenRangeRef>,
    diagnostics: &'a mut Vec<Diagnostic>,
}

impl ArgumentContext<'_> {
    /// A number literal or number token within `range`; `None` after a diagnostic. `value` has
    /// passed [`is_number`].
    fn number(&mut self, value: &StyleValue, range: PixelRange) -> Option<StyleNumber> {
        match value {
            StyleValue::Number(n) => match range.check(*n) {
                Ok(px) => Some(StyleNumber::Literal(px)),
                Err(msg) => {
                    self.diagnostics
                        .push(Diagnostic::coded("style.value", msg, self.span));
                    None
                }
            },
            StyleValue::Token { name, span } => check_number_token(
                name,
                *span,
                self.property_name,
                range,
                self.file,
                self.token_refs,
                self.diagnostics,
            )
            .map(StyleNumber::Token),
            _ => unreachable!("argument shape is checked"),
        }
    }

    /// A color literal or color token; `None` after a diagnostic. `value` has passed
    /// [`is_color`].
    fn color(&mut self, value: &StyleValue) -> Option<StyleColor> {
        match value {
            StyleValue::Color(rgba) => Some(StyleColor::Literal(*rgba)),
            StyleValue::Token { name, span } => {
                check_color_token(name, *span, self.property_name, self.diagnostics)
                    .map(StyleColor::Token)
            }
            _ => unreachable!("argument shape is checked"),
        }
    }

    fn signature(&mut self, expected: &str) {
        self.diagnostics.push(Diagnostic::coded(
            "style.signature",
            format!("style property `{}` expects {expected}", self.property_name),
            self.span,
        ));
    }

    /// `linear(angle, colors...)` or `radial(colors...)`. One wrong shape gives one diagnostic.
    fn gradient(&mut self, name: &str, args: &[StyleValue]) -> Option<StyleGradient> {
        let (angle, colors) = match name {
            "linear" => match args.split_first() {
                Some((angle, colors)) if is_number(angle) => (Some(angle), colors),
                _ => {
                    self.signature("an angle before the colors of `linear`");
                    return None;
                }
            },
            "radial" => (None, args),
            _ => {
                self.signature("one hex color, `linear(...)` or `radial(...)`");
                return None;
            }
        };
        if !(2..=MAX_GRADIENT_COLORS).contains(&colors.len()) || !colors.iter().all(is_color) {
            self.signature("2 to 8 colors in a gradient");
            return None;
        }
        let kind = match angle {
            Some(angle) => self
                .number(angle, PixelRange::Angle)
                .map(|angle| StyleGradientKind::Linear { angle }),
            None => Some(StyleGradientKind::Radial),
        };
        let resolved: Vec<_> = colors.iter().filter_map(|c| self.color(c)).collect();
        (resolved.len() == colors.len())
            .then_some(kind?)
            .map(|kind| StyleGradient::new(kind, resolved.into_iter()))
    }
}

fn property(
    entry: &StyleEntry,
    scope: &StyleTable,
    modifier: bool,
    file: Option<&Arc<Path>>,
    token_refs: &mut Vec<TokenRangeRef>,
    diagnostics: &mut Vec<Diagnostic>,
) -> ResolvedStyle {
    use StyleValue::{Bool, Call, Color, Error, Name, Number, Token};
    if entry.args.iter().any(|arg| matches!(arg, Error)) {
        return ResolvedStyle::default();
    }
    let mut style = ResolvedStyle::default();
    // For the effect properties; the borrows of the other arms end before theirs begin.
    let mut context = ArgumentContext {
        property_name: &entry.name,
        span: entry.span,
        file,
        token_refs: &mut *token_refs,
        diagnostics: &mut *diagnostics,
    };
    match (entry.name.as_str(), entry.args.as_slice()) {
        ("padding" | "padding_x" | "padding_y" | "width" | "height" | "size", [Number(n)]) => {
            match PixelRange::for_property(&entry.name).check(*n) {
                Ok(px) => write_length(&mut style, &entry.name, StyleLength::Px(px)),
                Err(msg) => diagnostics.push(Diagnostic::coded("style.value", msg, entry.span)),
            }
        }
        (
            "padding" | "padding_x" | "padding_y" | "width" | "height" | "size",
            [Token { name, span }],
        ) => {
            if let Some(token) = check_number_token(
                name,
                *span,
                &entry.name,
                PixelRange::for_property(&entry.name),
                file,
                token_refs,
                diagnostics,
            ) {
                write_length(&mut style, &entry.name, StyleLength::Token(token));
            }
        }
        (
            "radius" | "grow" | "shrink" | "min_width" | "max_width" | "min_height" | "max_height",
            [Number(n)],
        ) => match PixelRange::for_property(&entry.name).check(*n) {
            Ok(px) => write_number(&mut style, &entry.name, StyleNumber::Literal(px)),
            Err(msg) => diagnostics.push(Diagnostic::coded("style.value", msg, entry.span)),
        },
        (
            "radius" | "grow" | "shrink" | "min_width" | "max_width" | "min_height" | "max_height",
            [Token { name, span }],
        ) => {
            if let Some(token) = check_number_token(
                name,
                *span,
                &entry.name,
                PixelRange::for_property(&entry.name),
                file,
                token_refs,
                diagnostics,
            ) {
                write_number(&mut style, &entry.name, StyleNumber::Token(token));
            }
        }
        ("border", [w, c])
            if matches!(w, Number(_) | Token { .. }) && matches!(c, Color(_) | Token { .. }) =>
        {
            let width = match w {
                Number(n) => match PixelRange::Dimension.check(*n) {
                    Ok(px) => Some(StyleNumber::Literal(px)),
                    Err(msg) => {
                        diagnostics.push(Diagnostic::coded("style.value", msg, entry.span));
                        None
                    }
                },
                Token { name, span } => check_number_token(
                    name,
                    *span,
                    "border",
                    PixelRange::Dimension,
                    file,
                    token_refs,
                    diagnostics,
                )
                .map(StyleNumber::Token),
                _ => unreachable!(),
            };
            let color = match c {
                Color(rgba) => Some(StyleColor::Literal(*rgba)),
                Token { name, span } => {
                    check_color_token(name, *span, "border", diagnostics).map(StyleColor::Token)
                }
                _ => unreachable!(),
            };
            if let (Some(width), Some(color)) = (width, color) {
                style.border = Some(Border { width, color });
            }
        }
        ("bg" | "hover_bg", [Call { name, args, .. }]) => {
            if let Some(gradient) = context.gradient(name, args) {
                let fill = Some(StyleFill::Gradient(gradient));
                if entry.name == "bg" {
                    style.bg = fill;
                } else {
                    style.hover_bg = fill;
                }
            }
        }
        ("opacity", [n]) if is_number(n) => {
            style.opacity = context.number(n, PixelRange::Opacity);
        }
        ("clip", []) if modifier => style.clip = Some(true),
        ("clip", [Bool(b)]) if !modifier => style.clip = Some(*b),
        ("shadow", [x, y, blur, color])
            if is_number(x) && is_number(y) && is_number(blur) && is_color(color) =>
        {
            let x = context.number(x, PixelRange::ShadowOffset);
            let y = context.number(y, PixelRange::ShadowOffset);
            let blur = context.number(blur, PixelRange::ShadowBlur);
            let color = context.color(color);
            if let (Some(x), Some(y), Some(blur), Some(color)) = (x, y, blur, color) {
                style.shadow = Some(StyleShadow { x, y, blur, color });
            }
        }
        ("bg" | "hover_bg" | "color", [Color(c)]) => {
            write_color(&mut style, &entry.name, StyleColor::Literal(*c));
        }
        ("bg" | "hover_bg" | "color", [Token { name, span }]) => {
            if let Some(token) = check_color_token(name, *span, &entry.name, diagnostics) {
                write_color(&mut style, &entry.name, StyleColor::Token(token));
            }
        }
        ("bold", []) if modifier => style.weight = Some(StyleWeight::Bold),
        ("bold", [Bool(b)]) if !modifier => {
            style.weight = Some(if *b {
                StyleWeight::Bold
            } else {
                StyleWeight::Regular
            })
        }
        ("use", [Name(name)]) => match scope.get(name.as_str()).copied() {
            Some(found) => return found,
            None => diagnostics.push(Diagnostic::coded(
                "style.unknown_reference",
                format!("unknown style `{name}`"),
                entry.span,
            )),
        },
        (key, _) => {
            let expected = match key {
                "padding" | "padding_x" | "padding_y" | "width" | "height" | "radius" | "size"
                | "grow" | "shrink" | "min_width" | "max_width" | "min_height" | "max_height" => {
                    "one number"
                }
                "bg" | "hover_bg" => "one hex color or gradient",
                "color" => "one hex color",
                "opacity" => "one number",
                "clip" if modifier => "zero arguments",
                "clip" => "one boolean",
                "shadow" => "two offsets, a blur and a hex color",
                "border" => "a width and a hex color",
                "bold" if modifier => "zero arguments",
                "bold" => "one boolean",
                "use" => "one style name",
                _ => {
                    diagnostics.push(Diagnostic::coded(
                        "style.unknown_property",
                        format!("unknown style property `{key}`"),
                        entry.span,
                    ));
                    return style;
                }
            };
            diagnostics.push(Diagnostic::coded(
                "style.signature",
                format!("style property `{key}` expects {expected}"),
                entry.span,
            ));
        }
    }
    style
}

fn write_length(style: &mut ResolvedStyle, name: &str, value: StyleLength) {
    match name {
        "padding" => {
            style.padding_x = Some(value);
            style.padding_y = Some(value);
        }
        "padding_x" => style.padding_x = Some(value),
        "padding_y" => style.padding_y = Some(value),
        "width" => style.width = Some(value),
        "height" => style.height = Some(value),
        "size" => style.size = Some(value),
        _ => unreachable!("numeric style property"),
    }
}

/// Flattened base style before the first conditional `.use(...)` modifier, paired with ordered
/// conditional style layers.
pub(crate) struct ElementStylePlan<'a> {
    pub base: ResolvedStyle,
    pub layers: Vec<ResolvedStyleLayer<'a>>,
}

/// One conditional `.use(if ...)` modifier and the flattened unconditional modifiers that follow
/// it up to the next conditional modifier.
pub(crate) struct ResolvedStyleLayer<'a> {
    pub branches: Vec<(&'a Expr, ResolvedStyle)>,
    pub else_style: Option<ResolvedStyle>,
    pub after: ResolvedStyle,
}

impl ElementStylePlan<'_> {
    /// Clear any `StyleLength::Argument(_)` slot in `base` that every possible evaluation of a
    /// later layer unconditionally overrides, so overridden named arguments are never lowered or
    /// evaluated.
    pub(crate) fn prune_overridden_arguments(&mut self) {
        if self.layers.is_empty() {
            return;
        }
        fn layer_always_sets(
            layer: &ResolvedStyleLayer<'_>,
            has_slot: fn(&ResolvedStyle) -> bool,
        ) -> bool {
            if has_slot(&layer.after) {
                return true;
            }
            let Some(else_style) = &layer.else_style else {
                return false;
            };
            has_slot(else_style) && layer.branches.iter().all(|(_, s)| has_slot(s))
        }
        if matches!(self.base.padding_x, Some(StyleLength::Argument(_)))
            && self
                .layers
                .iter()
                .any(|l| layer_always_sets(l, |s| s.padding_x.is_some()))
        {
            self.base.padding_x = None;
        }
        if matches!(self.base.padding_y, Some(StyleLength::Argument(_)))
            && self
                .layers
                .iter()
                .any(|l| layer_always_sets(l, |s| s.padding_y.is_some()))
        {
            self.base.padding_y = None;
        }
        if matches!(self.base.width, Some(StyleLength::Argument(_)))
            && self
                .layers
                .iter()
                .any(|l| layer_always_sets(l, |s| s.width.is_some()))
        {
            self.base.width = None;
        }
        if matches!(self.base.height, Some(StyleLength::Argument(_)))
            && self
                .layers
                .iter()
                .any(|l| layer_always_sets(l, |s| s.height.is_some()))
        {
            self.base.height = None;
        }
        if matches!(self.base.size, Some(StyleLength::Argument(_)))
            && self
                .layers
                .iter()
                .any(|l| layer_always_sets(l, |s| s.size.is_some()))
        {
            self.base.size = None;
        }
    }
}

fn check_style_target(
    kind: Option<BuiltinElement>,
    patch: ResolvedStyle,
    span: Span,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if kind.is_some() && kind != Some(BuiltinElement::Button) && patch.hover_bg.is_some() {
        diagnostics.push(Diagnostic::coded(
            "style.target",
            "hover_bg requires a Button",
            span,
        ));
    }
    if kind.is_some()
        && !matches!(kind, Some(BuiltinElement::Column | BuiltinElement::Row))
        && patch.clip.is_some()
    {
        diagnostics.push(Diagnostic::coded(
            "style.target",
            "clip requires a Column or Row",
            span,
        ));
    }
    if matches!(
        kind,
        Some(BuiltinElement::Column | BuiltinElement::Row | BuiltinElement::ScrollView)
    ) && (patch.size.is_some() || patch.weight.is_some() || patch.color.is_some())
    {
        diagnostics.push(Diagnostic::coded(
            "style.target",
            "text styling requires Text, Button, or TextInput",
            span,
        ));
    }
}

#[inline(never)]
fn resolve_conditional_layer<'a>(
    if_style: &'a weft_syntax::IfStyle,
    kind: Option<BuiltinElement>,
    scope: &StyleTable,
    diagnostics: &mut Vec<Diagnostic>,
) -> ResolvedStyleLayer<'a> {
    let mut branches = Vec::with_capacity(if_style.branches.len());
    for branch in &if_style.branches {
        let patch = match scope.get(branch.style.as_str()).copied() {
            Some(found) => {
                check_style_target(kind, found, branch.style_span, diagnostics);
                found
            }
            None => {
                diagnostics.push(Diagnostic::coded(
                    "style.unknown_reference",
                    format!("unknown style `{}`", branch.style),
                    branch.style_span,
                ));
                ResolvedStyle::default()
            }
        };
        branches.push((&branch.condition, patch));
    }
    let else_style =
        if_style
            .else_style
            .as_ref()
            .map(|(name, span)| match scope.get(name.as_str()).copied() {
                Some(found) => {
                    check_style_target(kind, found, *span, diagnostics);
                    found
                }
                None => {
                    diagnostics.push(Diagnostic::coded(
                        "style.unknown_reference",
                        format!("unknown style `{name}`"),
                        *span,
                    ));
                    ResolvedStyle::default()
                }
            });
    ResolvedStyleLayer {
        branches,
        else_style,
        after: ResolvedStyle::default(),
    }
}

pub(crate) fn element_style<'a>(
    node: &'a ElementNode,
    kind: Option<BuiltinElement>,
    scope: &StyleTable,
    file: Option<&Arc<Path>>,
    token_refs: &mut Vec<TokenRangeRef>,
    diagnostics: &mut Vec<Diagnostic>,
) -> ElementStylePlan<'a> {
    let mut base = ResolvedStyle::default();
    for (i, arg) in node.named_args.iter().enumerate() {
        match arg.name.as_str() {
            "padding" | "width" | "height" | "size" | "gap" => {
                if matches!(arg.value.kind, ExprKind::If(_)) {
                    let range = PixelRange::for_property(&arg.name);
                    let mut had_error = false;
                    Number::fold_conditional_values(&arg.value, |val_span, folded| {
                        let checked = match folded {
                            Ok(Some(n)) => range
                                .check(n.as_f64())
                                .map(|_| ())
                                .map_err(|e| (e, val_span)),
                            Ok(None) => Ok(()),
                            Err((e, span)) => Err((e, span)),
                        };
                        if let Err((e, span)) = checked {
                            diagnostics.push(Diagnostic::coded(
                                "style.value",
                                format!("argument `{}`: {e}", arg.name),
                                span,
                            ));
                            had_error = true;
                        }
                    });
                    if !had_error && arg.name != "gap" {
                        write_length(&mut base, &arg.name, StyleLength::Argument(i));
                    }
                    continue;
                }
                let px = match Number::constant(&arg.value) {
                    Ok(Some(n)) => PixelRange::for_property(&arg.name)
                        .check(n.as_f64())
                        .map(Some)
                        .map_err(|e| (e, arg.span)),
                    Ok(None) => Ok(None),
                    Err((e, span)) => Err((e, span)),
                };
                let value = match px {
                    Ok(Some(px)) => StyleLength::Px(px),
                    Ok(None) => StyleLength::Argument(i),
                    Err((e, span)) => {
                        diagnostics.push(Diagnostic::coded(
                            "style.value",
                            format!("argument `{}`: {e}", arg.name),
                            span,
                        ));
                        continue;
                    }
                };
                if arg.name != "gap" {
                    write_length(&mut base, &arg.name, value);
                }
            }
            "weight" => {
                if let ExprKind::Ident(s) = &arg.value.kind {
                    base.weight = match s.as_str() {
                        "regular" => Some(StyleWeight::Regular),
                        "medium" => Some(StyleWeight::Medium),
                        "bold" => Some(StyleWeight::Bold),
                        _ => None,
                    };
                }
            }
            _ => {}
        }
    }
    let mut layers: Vec<ResolvedStyleLayer<'a>> = Vec::new();
    for entry in &node.modifiers {
        if let ("use", [StyleValue::If(if_style)]) = (entry.name.as_str(), entry.args.as_slice()) {
            layers.push(resolve_conditional_layer(
                if_style,
                kind,
                scope,
                diagnostics,
            ));
            continue;
        }
        let patch = property(entry, scope, true, file, token_refs, diagnostics);
        check_style_target(kind, patch, entry.span, diagnostics);
        if let Some(last) = layers.last_mut() {
            last.after.overlay(patch);
        } else {
            base.overlay(patch);
        }
    }
    ElementStylePlan { base, layers }
}
