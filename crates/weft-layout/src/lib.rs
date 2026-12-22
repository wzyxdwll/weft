use taffy::prelude as tf;
use taffy::TaffyTree;

/// 2D size in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

/// 2D rectangle in logical pixels (window/root coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    /// Inset opposite sides equally, collapsing at the center when padding exceeds an axis.
    pub fn inset(self, horizontal: f32, vertical: f32) -> Self {
        let dx = horizontal.min(self.width * 0.5);
        let dy = vertical.min(self.height * 0.5);
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: self.width - dx * 2.0,
            height: self.height - dy * 2.0,
        }
    }

    /// Half-open hit test (`[x, x + width) × [y, y + height)`), excluding zero/negative area.
    pub fn contains(&self, px: f32, py: f32) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && px >= self.x
            && px < self.x + self.width
            && py >= self.y
            && py < self.y + self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FlexDirection {
    Row,
    #[default]
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlignItems {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JustifyContent {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
}

/// Core Flexbox layout style properties mapped from `.wf` attributes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutStyle {
    pub direction: FlexDirection,
    pub gap: f32,
    pub padding: f32,
    /// Axis-specific overrides for the uniform padding.
    pub padding_x: Option<f32>,
    pub padding_y: Option<f32>,
    pub align_items: AlignItems,
    pub justify_content: JustifyContent,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub min_height: Option<f32>,
    pub max_height: Option<f32>,
    pub grow: f32,
    pub shrink: f32,
    pub fill_width: bool,
    pub fill_height: bool,
    /// When true, lays out as a Taffy scroll container (`overflow: hidden` on both axes,
    /// `justify-content: flex-start`) and reports `scroll_height()` in [`LayoutNodeResult`].
    pub scroll_container: bool,
}

impl Default for LayoutStyle {
    fn default() -> Self {
        Self {
            direction: FlexDirection::default(),
            gap: 0.0,
            padding: 0.0,
            padding_x: None,
            padding_y: None,
            align_items: AlignItems::default(),
            justify_content: JustifyContent::default(),
            width: None,
            height: None,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            grow: 0.0,
            shrink: 1.0,
            fill_width: false,
            fill_height: false,
            scroll_container: false,
        }
    }
}

/// Pre-measured bounds for a width-aware text leaf.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextLeaf {
    /// Caller-chosen identifier passed back to the height callback.
    pub id: usize,
    /// Natural single-line (explicit-break-only) size.
    pub natural: Size,
    /// Answer from measuring at maximum width 0: `width` is the min-content width,
    /// and `height` is the height wrapped at content width 0.
    pub zero_width: Size,
}

/// Intrinsic content sizing for a leaf node.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LeafContent {
    /// Container or empty leaf with zero intrinsic size.
    #[default]
    None,
    /// Leaf with fixed intrinsic size (e.g., plain leaves or `compute_stack_layout`).
    Fixed(Size),
    /// Width-aware text leaf measured during layout through the height callback.
    Text(TextLeaf),
}

/// Input layout tree node passed into [`compute_layout`].
#[derive(Debug, Clone)]
pub struct LayoutNodeSpec {
    pub style: LayoutStyle,
    /// Intrinsic leaf content supplied via Taffy's measure callback while keeping unspecified
    /// axes `auto` so `align: stretch` and Flexbox sizing work per CSS Flexbox.
    pub leaf: LeafContent,
    pub children: Vec<LayoutNodeSpec>,
}

/// Computed absolute bounding box for each node in the layout tree.
#[derive(Debug, Clone)]
pub struct LayoutNodeResult {
    pub rect: Rect,
    /// Final unrounded content-box width for a [`LeafContent::Text`] node
    /// (unrounded border-box width minus both horizontal paddings, never below `0.0`).
    pub unrounded_content_width: Option<f32>,
    /// Rounded Taffy `Layout::scroll_height()` for scroll containers, or `0.0` for other nodes.
    pub scroll_height: f32,
    pub children: Vec<LayoutNodeResult>,
}

/// Compute Flexbox layout for a UI tree inside `viewport` using `taffy`.
///
/// `measure_height` is called on the calling thread for any [`LeafContent::Text`] node whose
/// height is needed at a positive content width strictly below its natural width.
///
/// Returns an error if laying out a deep tree requires a larger worker stack and the operating
/// system cannot start the layout thread.
pub fn compute_layout<F>(
    root: &LayoutNodeSpec,
    viewport: Size,
    mut measure_height: F,
) -> Result<LayoutNodeResult, String>
where
    F: FnMut(usize, f32) -> f32,
{
    let available = tf::Size {
        width: tf::AvailableSpace::Definite(viewport.width),
        height: tf::AvailableSpace::Definite(viewport.height),
    };
    compute_layout_with_available(root, available, &mut measure_height)
}

/// Nesting depth above which Taffy's recursive Flexbox pass runs on an 8 MiB worker stack.
///
/// Measured on debug `weft.exe` with reduced PE stack reserves: a depth-64 layout tree (63 nested
/// elements under the viewport node) on the direct path overflows a 512 KiB main-thread stack and
/// passes at 640 KiB, consuming over half of Windows's default 1 MiB main-thread stack before
/// `winit` event dispatch in `weft run` and `weft dev`. Lowering the threshold to 32 leaves ample
/// headroom on the main thread while keeping shallow trees direct.
const DEEP_LAYOUT_DEPTH_THRESHOLD: usize = 32;
const DEEP_LAYOUT_STACK_BYTES: usize = 8 * 1024 * 1024;

fn spec_depth_exceeds(root: &LayoutNodeSpec, limit: usize) -> bool {
    let mut stack = vec![(root, 1usize)];
    while let Some((node, depth)) = stack.pop() {
        if depth > limit {
            return true;
        }
        for child in &node.children {
            stack.push((child, depth + 1));
        }
    }
    false
}

#[derive(Clone, Copy)]
enum LeafContext {
    Fixed(Size),
    Text {
        leaf: TextLeaf,
        pad_x: f32,
        has_width: bool,
        fill_width: bool,
        has_height: bool,
        fill_height: bool,
        min_width: Option<f32>,
        max_width: Option<f32>,
    },
}

fn compute_layout_direct(
    root: &LayoutNodeSpec,
    available: tf::Size<tf::AvailableSpace>,
    measure_height: &mut dyn FnMut(usize, f32) -> f32,
) -> LayoutNodeResult {
    let mut tree: TaffyTree<LeafContext> = TaffyTree::new();
    let root_id = build_taffy_tree(&mut tree, root);

    tree.compute_layout_with_measure(
        root_id,
        available,
        |inputs, _node_id, node_context, style| match node_context.copied() {
            Some(LeafContext::Text {
                leaf,
                pad_x,
                has_width,
                fill_width,
                has_height,
                fill_height,
                min_width,
                max_width,
            }) => taffy::compute_leaf_layout(
                inputs,
                style,
                |_, _| 0.0,
                |_known_dimensions, available_space| {
                    let style_sets_width =
                        has_width || (fill_width && inputs.parent_size.width.is_some());
                    let width_fixed = inputs.known_dimensions.width.is_some()
                        || (inputs.sizing_mode == taffy::SizingMode::InherentSize
                            && style_sets_width);

                    let mut content_width = if width_fixed {
                        match available_space.width {
                            tf::AvailableSpace::Definite(w) => w,
                            _ => {
                                unreachable!("fixed width always yields definite available space")
                            }
                        }
                    } else {
                        let mut w = match available_space.width {
                            tf::AvailableSpace::MinContent => leaf.zero_width.width,
                            tf::AvailableSpace::MaxContent => leaf.natural.width,
                            tf::AvailableSpace::Definite(a) => {
                                leaf.natural.width.min(leaf.zero_width.width.max(a))
                            }
                        };
                        if let Some(max_w) = max_width {
                            w = w.min(max_w - pad_x);
                        }
                        if let Some(min_w) = min_width {
                            w = w.max(min_w - pad_x);
                        }
                        w
                    };
                    if content_width <= 0.0 {
                        content_width = 0.0;
                    }

                    let style_sets_height =
                        has_height || (fill_height && inputs.parent_size.height.is_some());
                    let height_unused = inputs.axis == taffy::RequestedAxis::Horizontal
                        || inputs.known_dimensions.height.is_some()
                        || (inputs.sizing_mode == taffy::SizingMode::InherentSize
                            && style_sets_height);

                    let content_height = if height_unused || content_width >= leaf.natural.width {
                        leaf.natural.height
                    } else if content_width == 0.0 {
                        leaf.zero_width.height
                    } else {
                        measure_height(leaf.id, content_width)
                    };

                    tf::Size {
                        width: content_width,
                        height: content_height,
                    }
                },
            ),
            Some(LeafContext::Fixed(intrinsic)) => taffy::compute_leaf_layout(
                inputs,
                style,
                |_, _| 0.0,
                |known_dimensions, _available_space| tf::Size {
                    width: known_dimensions.width.unwrap_or(intrinsic.width),
                    height: known_dimensions.height.unwrap_or(intrinsic.height),
                },
            ),
            None => taffy::compute_leaf_layout(
                inputs,
                style,
                |_, _| 0.0,
                |known_dimensions, _available_space| tf::Size {
                    width: known_dimensions.width.unwrap_or(0.0),
                    height: known_dimensions.height.unwrap_or(0.0),
                },
            ),
        },
    )
    .expect("taffy layout computation failed");

    extract_results(&tree, root_id, root)
}

fn compute_layout_with_available(
    root: &LayoutNodeSpec,
    available: tf::Size<tf::AvailableSpace>,
    measure_height: &mut dyn FnMut(usize, f32) -> f32,
) -> Result<LayoutNodeResult, String> {
    if spec_depth_exceeds(root, DEEP_LAYOUT_DEPTH_THRESHOLD) {
        return std::thread::scope(|scope| {
            let (req_tx, req_rx) = std::sync::mpsc::channel::<(usize, f32)>();
            let (resp_tx, resp_rx) = std::sync::mpsc::channel::<f32>();
            let handle = match std::thread::Builder::new()
                .name("weft-deep-layout".into())
                .stack_size(DEEP_LAYOUT_STACK_BYTES)
                .spawn_scoped(scope, move || {
                    let mut relay = |id, width| {
                        if req_tx.send((id, width)).is_err() {
                            return 0.0;
                        }
                        resp_rx.recv().unwrap_or(0.0)
                    };
                    compute_layout_direct(root, available, &mut relay)
                }) {
                Ok(handle) => handle,
                Err(err) => return Err(format!("could not start layout thread: {err}")),
            };
            {
                let req_rx = req_rx;
                let resp_tx = resp_tx;
                while let Ok((id, width)) = req_rx.recv() {
                    let height = measure_height(id, width);
                    if resp_tx.send(height).is_err() {
                        break;
                    }
                }
            }
            match handle.join() {
                Ok(result) => Ok(result),
                Err(payload) => std::panic::resume_unwind(payload),
            }
        });
    }
    Ok(compute_layout_direct(root, available, measure_height))
}

fn opt_bound(value: Option<f32>) -> tf::LengthPercentageAuto {
    value
        .map(tf::LengthPercentageAuto::length)
        .unwrap_or_else(tf::LengthPercentageAuto::auto)
}

fn to_taffy_style(s: &LayoutStyle) -> tf::Style {
    let width = if let Some(w) = s.width {
        tf::Dimension::length(w)
    } else if s.fill_width {
        tf::Dimension::percent(1.0)
    } else {
        tf::Dimension::auto()
    };

    let height = if let Some(h) = s.height {
        tf::Dimension::length(h)
    } else if s.fill_height {
        tf::Dimension::percent(1.0)
    } else {
        tf::Dimension::auto()
    };

    tf::Style {
        display: tf::Display::Flex,
        overflow: if s.scroll_container {
            taffy::Point {
                x: taffy::Overflow::Hidden,
                y: taffy::Overflow::Hidden,
            }
        } else {
            taffy::Point {
                x: taffy::Overflow::Visible,
                y: taffy::Overflow::Visible,
            }
        },
        flex_direction: match s.direction {
            FlexDirection::Row => tf::FlexDirection::Row,
            FlexDirection::Column => tf::FlexDirection::Column,
        },
        flex_grow: s.grow,
        flex_shrink: s.shrink,
        align_items: match s.align_items {
            AlignItems::Start => tf::AlignItems::FLEX_START,
            AlignItems::Center => tf::AlignItems::CENTER,
            AlignItems::End => tf::AlignItems::FLEX_END,
            AlignItems::Stretch => tf::AlignItems::STRETCH,
        },
        justify_content: if s.scroll_container {
            tf::JustifyContent::FLEX_START
        } else {
            match s.justify_content {
                JustifyContent::Start => tf::JustifyContent::FLEX_START,
                JustifyContent::Center => tf::JustifyContent::CENTER,
                JustifyContent::End => tf::JustifyContent::FLEX_END,
                JustifyContent::SpaceBetween => tf::JustifyContent::SPACE_BETWEEN,
            }
        },
        gap: tf::Size {
            width: tf::LengthPercentage::length(s.gap),
            height: tf::LengthPercentage::length(s.gap),
        },
        padding: tf::Rect {
            left: tf::LengthPercentage::length(s.padding_x.unwrap_or(s.padding)),
            right: tf::LengthPercentage::length(s.padding_x.unwrap_or(s.padding)),
            top: tf::LengthPercentage::length(s.padding_y.unwrap_or(s.padding)),
            bottom: tf::LengthPercentage::length(s.padding_y.unwrap_or(s.padding)),
        },
        size: tf::Size { width, height },
        min_size: tf::Size {
            width: opt_bound(s.min_width),
            height: opt_bound(s.min_height),
        },
        max_size: tf::Size {
            width: opt_bound(s.max_width),
            height: opt_bound(s.max_height),
        },
        ..Default::default()
    }
}

fn build_taffy_tree(tree: &mut TaffyTree<LeafContext>, root: &LayoutNodeSpec) -> tf::NodeId {
    enum Task<'a> {
        Enter(&'a LayoutNodeSpec),
        Build(&'a LayoutNodeSpec, usize),
    }
    let mut stack = vec![Task::Enter(root)];
    let mut built: Vec<tf::NodeId> = Vec::new();
    while let Some(task) = stack.pop() {
        match task {
            Task::Enter(spec) => {
                let count = spec.children.len();
                stack.push(Task::Build(spec, count));
                for child in spec.children.iter().rev() {
                    stack.push(Task::Enter(child));
                }
            }
            Task::Build(spec, child_count) => {
                let split = built.len() - child_count;
                let taffy_style = to_taffy_style(&spec.style);
                let node_id = if child_count == 0 {
                    match spec.leaf {
                        LeafContent::None => {
                            tree.new_leaf(taffy_style).expect("taffy new_leaf failed")
                        }
                        LeafContent::Fixed(sz) => tree
                            .new_leaf_with_context(taffy_style, LeafContext::Fixed(sz))
                            .expect("taffy new_leaf_with_context failed"),
                        LeafContent::Text(leaf) => {
                            let px = spec.style.padding_x.unwrap_or(spec.style.padding);
                            tree.new_leaf_with_context(
                                taffy_style,
                                LeafContext::Text {
                                    leaf,
                                    pad_x: px * 2.0,
                                    has_width: spec.style.width.is_some(),
                                    fill_width: spec.style.fill_width,
                                    has_height: spec.style.height.is_some(),
                                    fill_height: spec.style.fill_height,
                                    min_width: spec.style.min_width,
                                    max_width: spec.style.max_width,
                                },
                            )
                            .expect("taffy new_leaf_with_context failed")
                        }
                    }
                } else {
                    tree.new_with_children(taffy_style, &built[split..])
                        .expect("taffy new_with_children failed")
                };
                built.truncate(split);
                built.push(node_id);
            }
        }
    }
    built.pop().expect("root taffy node")
}

fn extract_results(
    tree: &TaffyTree<LeafContext>,
    root_id: tf::NodeId,
    root_spec: &LayoutNodeSpec,
) -> LayoutNodeResult {
    enum Task<'a> {
        Enter(tf::NodeId, &'a LayoutNodeSpec, f32, f32),
        Finish(Rect, Option<f32>, f32, usize),
    }
    let mut stack = vec![Task::Enter(root_id, root_spec, 0.0, 0.0)];
    let mut results: Vec<LayoutNodeResult> = Vec::new();
    while let Some(task) = stack.pop() {
        match task {
            Task::Enter(node_id, spec, parent_x, parent_y) => {
                let layout = tree.layout(node_id).expect("missing taffy layout");
                let abs_x = parent_x + layout.location.x;
                let abs_y = parent_y + layout.location.y;
                let rect = Rect {
                    x: abs_x,
                    y: abs_y,
                    width: layout.size.width,
                    height: layout.size.height,
                };
                let unrounded_content_width = match spec.leaf {
                    LeafContent::Text(_) => {
                        let unrounded = tree.unrounded_layout(node_id);
                        let px = spec.style.padding_x.unwrap_or(spec.style.padding);
                        let w = unrounded.size.width - px * 2.0;
                        Some(if w <= 0.0 { 0.0 } else { w })
                    }
                    LeafContent::None | LeafContent::Fixed(_) => None,
                };
                let scroll_height = if spec.style.scroll_container {
                    layout.scroll_height()
                } else {
                    0.0
                };
                let taffy_children = tree.children(node_id).expect("missing taffy children");
                let count = taffy_children.len().min(spec.children.len());
                stack.push(Task::Finish(
                    rect,
                    unrounded_content_width,
                    scroll_height,
                    count,
                ));
                for (cid, cspec) in taffy_children.into_iter().zip(spec.children.iter()).rev() {
                    stack.push(Task::Enter(cid, cspec, abs_x, abs_y));
                }
            }
            Task::Finish(rect, unrounded_content_width, scroll_height, child_count) => {
                let split = results.len() - child_count;
                let children = results.split_off(split);
                results.push(LayoutNodeResult {
                    rect,
                    unrounded_content_width,
                    scroll_height,
                    children,
                });
            }
        }
    }
    results.pop().expect("root layout result")
}

/// Convenience helper for natural-sized linear column/row layout calculations using content
/// constraints (`MaxContent` on unspecified axes; for percentage fill against a real viewport,
/// call [`compute_layout`] with the explicit viewport size).
pub fn compute_stack_layout(style: LayoutStyle, child_sizes: &[Size]) -> (Size, Vec<Rect>) {
    let root = LayoutNodeSpec {
        style,
        leaf: LeafContent::None,
        children: child_sizes
            .iter()
            .map(|&sz| LayoutNodeSpec {
                style: LayoutStyle::default(),
                leaf: LeafContent::Fixed(sz),
                children: Vec::new(),
            })
            .collect(),
    };
    let available = tf::Size {
        width: style
            .width
            .map(tf::AvailableSpace::Definite)
            .unwrap_or(tf::AvailableSpace::MaxContent),
        height: style
            .height
            .map(tf::AvailableSpace::Definite)
            .unwrap_or(tf::AvailableSpace::MaxContent),
    };
    let mut noop = |_, _| 0.0;
    let result = compute_layout_direct(&root, available, &mut noop);
    let total = Size {
        width: result.rect.width,
        height: result.rect.height,
    };
    let rects = result.children.into_iter().map(|c| c.rect).collect();
    (total, rects)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_padding_applies_to_container_and_intrinsically_measured_leaf_once() {
        use tf::TaffyMaxContent;
        let leaf = LayoutNodeSpec {
            style: LayoutStyle {
                padding: 8.0,
                padding_x: Some(3.0),
                ..Default::default()
            },
            leaf: LeafContent::Fixed(Size {
                width: 20.0,
                height: 10.0,
            }),
            children: vec![],
        };
        let root = LayoutNodeSpec {
            style: LayoutStyle {
                padding_x: Some(7.0),
                padding_y: Some(5.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![leaf],
        };
        let mut noop = |_, _| 0.0;
        let result =
            compute_layout_with_available(&root, tf::Size::MAX_CONTENT, &mut noop).unwrap();
        assert_eq!(
            result.rect,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 40.0,
                height: 36.0
            }
        );
        assert_eq!(
            result.children[0].rect,
            Rect {
                x: 7.0,
                y: 5.0,
                width: 26.0,
                height: 26.0
            }
        );
    }

    #[test]
    fn stacks_children_in_column_via_taffy() {
        let style = LayoutStyle {
            direction: FlexDirection::Column,
            gap: 10.0,
            padding: 8.0,
            ..Default::default()
        };
        let (total, rects) = compute_stack_layout(
            style,
            &[
                Size {
                    width: 100.0,
                    height: 20.0,
                },
                Size {
                    width: 80.0,
                    height: 30.0,
                },
            ],
        );

        assert_eq!(
            total,
            Size {
                width: 116.0,
                height: 76.0
            }
        );
        assert_eq!(rects[0].y, 8.0);
        assert_eq!(rects[1].y, 38.0);
    }

    #[test]
    fn centers_card_inside_viewport() {
        let root = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                fill_width: true,
                fill_height: true,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle {
                    width: Some(200.0),
                    height: Some(100.0),
                    ..Default::default()
                },
                leaf: LeafContent::None,
                children: Vec::new(),
            }],
        };

        let result = compute_layout(
            &root,
            Size {
                width: 600.0,
                height: 400.0,
            },
            |_, _| 0.0,
        )
        .unwrap();
        assert_eq!(result.children[0].rect.x, 200.0);
        assert_eq!(result.children[0].rect.y, 150.0);
    }

    #[test]
    fn stretch_expands_auto_leaves_in_column_and_row_respecting_padding_and_explicit_size() {
        // Fixed-width Column with padding & align: stretch
        let col = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                width: Some(300.0),
                padding: 12.0,
                align_items: AlignItems::Stretch,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![
                // Auto width -> stretches to 300 - 24 = 276, keeps natural height 36
                LayoutNodeSpec {
                    style: LayoutStyle::default(),
                    leaf: LeafContent::Fixed(Size {
                        width: 80.0,
                        height: 36.0,
                    }),
                    children: Vec::new(),
                },
                // Explicit width 120 -> takes precedence over stretch
                LayoutNodeSpec {
                    style: LayoutStyle {
                        width: Some(120.0),
                        ..Default::default()
                    },
                    leaf: LeafContent::Fixed(Size {
                        width: 80.0,
                        height: 36.0,
                    }),
                    children: Vec::new(),
                },
            ],
        };
        let col_res = compute_layout(
            &col,
            Size {
                width: 600.0,
                height: 400.0,
            },
            |_, _| 0.0,
        )
        .unwrap();
        assert_eq!(col_res.children[0].rect.width, 276.0);
        assert_eq!(col_res.children[0].rect.height, 36.0);
        assert_eq!(col_res.children[1].rect.width, 120.0);
        assert_eq!(col_res.children[1].rect.height, 36.0);

        // Fixed-height Row with padding & align: stretch
        let row = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                height: Some(120.0),
                padding: 10.0,
                align_items: AlignItems::Stretch,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle::default(),
                leaf: LeafContent::Fixed(Size {
                    width: 90.0,
                    height: 30.0,
                }),
                children: Vec::new(),
            }],
        };
        let row_res = compute_layout(
            &row,
            Size {
                width: 600.0,
                height: 400.0,
            },
            |_, _| 0.0,
        )
        .unwrap();
        assert_eq!(row_res.children[0].rect.width, 90.0);
        assert_eq!(row_res.children[0].rect.height, 100.0);

        // Non-stretch alignment preserves natural leaf dimensions
        let start_col = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                width: Some(300.0),
                align_items: AlignItems::Start,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle::default(),
                leaf: LeafContent::Fixed(Size {
                    width: 80.0,
                    height: 36.0,
                }),
                children: Vec::new(),
            }],
        };
        let start_res = compute_layout(
            &start_col,
            Size {
                width: 600.0,
                height: 400.0,
            },
            |_, _| 0.0,
        )
        .unwrap();
        assert_eq!(start_res.children[0].rect.width, 80.0);
        assert_eq!(start_res.children[0].rect.height, 36.0);
    }

    #[test]
    fn stack_layout_uses_content_constraints_for_empty_and_over_10k_children() {
        let (empty_total, empty_rects) = compute_stack_layout(
            LayoutStyle {
                padding: 8.0,
                fill_width: true,
                ..Default::default()
            },
            &[],
        );
        assert_eq!(
            empty_total,
            Size {
                width: 16.0,
                height: 16.0
            }
        );
        assert!(empty_rects.is_empty());

        let (wide_total, wide_rects) = compute_stack_layout(
            LayoutStyle::default(),
            &[Size {
                width: 12_500.0,
                height: 40.0,
            }],
        );
        assert_eq!(
            wide_total,
            Size {
                width: 12_500.0,
                height: 40.0
            }
        );
        assert_eq!(wide_rects[0].width, 12_500.0);
    }

    #[test]
    fn rect_contains_uses_half_open_bounds_and_excludes_zero_area() {
        let a = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 40.0,
        };
        let b = Rect {
            x: 100.0,
            y: 0.0,
            width: 100.0,
            height: 40.0,
        };
        assert!(a.contains(0.0, 0.0));
        assert!(!a.contains(100.0, 20.0));
        assert!(b.contains(100.0, 20.0));

        let empty = Rect {
            x: 10.0,
            y: 10.0,
            width: 0.0,
            height: 20.0,
        };
        assert!(!empty.contains(10.0, 15.0));
    }

    fn box_node(style: LayoutStyle) -> LayoutNodeSpec {
        LayoutNodeSpec {
            style,
            leaf: LeafContent::None,
            children: Vec::new(),
        }
    }

    fn fixed_node(style: LayoutStyle, width: f32, height: f32) -> LayoutNodeSpec {
        LayoutNodeSpec {
            style,
            leaf: LeafContent::Fixed(Size { width, height }),
            children: Vec::new(),
        }
    }

    fn text_node(style: LayoutStyle, id: usize, natural: Size, zero_width: Size) -> LayoutNodeSpec {
        LayoutNodeSpec {
            style,
            leaf: LeafContent::Text(TextLeaf {
                id,
                natural,
                zero_width,
            }),
            children: Vec::new(),
        }
    }

    #[test]
    fn flex_grow_shares_by_factor_including_fractional_sums_with_and_without_gap() {
        let vp = Size {
            width: 400.0,
            height: 300.0,
        };

        // 1:3 ratio in a 100px row -> 25 and 75.
        let proportional = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(100.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    grow: 1.0,
                    ..Default::default()
                }),
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    grow: 3.0,
                    ..Default::default()
                }),
            ],
        };
        let res = compute_layout(&proportional, vp, |_, _| 0.0).unwrap();
        assert_eq!(res.children[0].rect.width, 25.0);
        assert_eq!(res.children[1].rect.width, 75.0);

        // Fractional sum < 1 without gap: single item grow 0.5 takes half of free space (50).
        let half = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(100.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![box_node(LayoutStyle {
                width: Some(0.0),
                height: Some(20.0),
                grow: 0.5,
                ..Default::default()
            })],
        };
        let half_res = compute_layout(&half, vp, |_, _| 0.0).unwrap();
        assert_eq!(half_res.children[0].rect.width, 50.0);

        // Two items with width 0 and grow 0.25 without gap -> 25 each.
        let quarters_no_gap = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(100.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    grow: 0.25,
                    ..Default::default()
                }),
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    grow: 0.25,
                    ..Default::default()
                }),
            ],
        };
        let q_no_gap = compute_layout(&quarters_no_gap, vp, |_, _| 0.0).unwrap();
        assert_eq!(q_no_gap.children[0].rect.width, 25.0);
        assert_eq!(q_no_gap.children[1].rect.width, 25.0);

        // RFC 0009 Flex sizing: 100px Row with gap 20 and two items with width 0 and grow 0.25
        // get 10 pixels each under Taffy 0.16.
        let quarters_with_gap = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(100.0),
                gap: 20.0,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    grow: 0.25,
                    ..Default::default()
                }),
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    grow: 0.25,
                    ..Default::default()
                }),
            ],
        };
        let q_gap = compute_layout(&quarters_with_gap, vp, |_, _| 0.0).unwrap();
        assert_eq!(q_gap.children[0].rect.width, 10.0);
        assert_eq!(q_gap.children[1].rect.width, 10.0);
    }

    #[test]
    fn flex_shrink_weights_by_inner_base_size_with_unequal_paddings() {
        let vp = Size {
            width: 400.0,
            height: 300.0,
        };
        // Item A: width 100, padding_x 0 -> inner base 100.
        // Item B: width 100, padding_x 25 (total horizontal padding 50) -> inner base 50.
        // In a 140px Row (overflow 60), A shrinks by 60 * 100/150 = 40 -> 60,
        // B shrinks by 60 * 50/150 = 20 -> 80.
        let row = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(140.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![
                box_node(LayoutStyle {
                    width: Some(100.0),
                    height: Some(20.0),
                    min_width: Some(0.0),
                    ..Default::default()
                }),
                box_node(LayoutStyle {
                    width: Some(100.0),
                    height: Some(20.0),
                    padding_x: Some(25.0),
                    min_width: Some(0.0),
                    ..Default::default()
                }),
            ],
        };
        let res = compute_layout(&row, vp, |_, _| 0.0).unwrap();
        assert_eq!(res.children[0].rect.width, 60.0);
        assert_eq!(res.children[1].rect.width, 80.0);

        // Padding floor: in a 40px Row, B cannot shrink below its horizontal padding of 50 while
        // A shrinks to 0.
        let tight_row = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(40.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: row.children,
        };
        let tight_res = compute_layout(&tight_row, vp, |_, _| 0.0).unwrap();
        assert_eq!(tight_res.children[0].rect.width, 0.0);
        assert_eq!(tight_res.children[1].rect.width, 50.0);
    }

    #[test]
    fn automatic_minimum_and_min_width_zero_below_it() {
        let vp = Size {
            width: 400.0,
            height: 300.0,
        };
        let nat = Size {
            width: 160.0,
            height: 20.0,
        };
        let zero = Size {
            width: 64.0,
            height: 60.0,
        };

        // Without min_width, the label refuses to shrink below its min-content width of 64.
        let auto_min_row = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(40.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![text_node(LayoutStyle::default(), 0, nat, zero)],
        };
        let res_auto = compute_layout(&auto_min_row, vp, |_, _| 40.0).unwrap();
        assert_eq!(res_auto.children[0].rect.width, 64.0);
        assert_eq!(res_auto.children[0].rect.height, 40.0);

        // With min_width: 0, the label shrinks to 40 below its min-content width.
        let zero_min_row = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(40.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![text_node(
                LayoutStyle {
                    min_width: Some(0.0),
                    ..Default::default()
                },
                0,
                nat,
                zero,
            )],
        };
        let mut queried = Vec::new();
        let res_zero = compute_layout(&zero_min_row, vp, |id, w| {
            queried.push((id, w));
            60.0
        })
        .unwrap();
        assert_eq!(res_zero.children[0].rect.width, 40.0);
        assert_eq!(res_zero.children[0].rect.height, 60.0);
        assert_eq!(queried, vec![(0, 40.0)]);

        // A label with width: 200 and short text (natural = min-content = 40) in a 120px Row
        // alongside an 80px non-shrinking sibling has automatic minimum 40, not 200.
        let short = Size {
            width: 40.0,
            height: 20.0,
        };
        let short_with_width = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(120.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![
                text_node(
                    LayoutStyle {
                        width: Some(200.0),
                        ..Default::default()
                    },
                    0,
                    short,
                    short,
                ),
                box_node(LayoutStyle {
                    width: Some(80.0),
                    height: Some(20.0),
                    shrink: 0.0,
                    ..Default::default()
                }),
            ],
        };
        let res_short = compute_layout(&short_with_width, vp, |_, _| 20.0).unwrap();
        assert_eq!(res_short.children[0].rect.width, 40.0);
        assert_eq!(res_short.children[1].rect.width, 80.0);
    }

    #[test]
    fn min_and_max_bounds_on_both_axes_with_min_winning_over_max() {
        let vp = Size {
            width: 400.0,
            height: 300.0,
        };
        let col = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                width: Some(300.0),
                height: Some(300.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![
                // Clamped by min_width and min_height.
                box_node(LayoutStyle {
                    width: Some(20.0),
                    height: Some(10.0),
                    min_width: Some(60.0),
                    min_height: Some(40.0),
                    ..Default::default()
                }),
                // Clamped by max_width and max_height.
                box_node(LayoutStyle {
                    width: Some(200.0),
                    height: Some(150.0),
                    max_width: Some(80.0),
                    max_height: Some(50.0),
                    ..Default::default()
                }),
                // Minimum wins when min > max on both axes.
                box_node(LayoutStyle {
                    width: Some(70.0),
                    height: Some(50.0),
                    min_width: Some(90.0),
                    max_width: Some(50.0),
                    min_height: Some(70.0),
                    max_height: Some(30.0),
                    ..Default::default()
                }),
            ],
        };
        let res = compute_layout(&col, vp, |_, _| 0.0).unwrap();
        assert_eq!(
            (res.children[0].rect.width, res.children[0].rect.height),
            (60.0, 40.0)
        );
        assert_eq!(
            (res.children[1].rect.width, res.children[1].rect.height),
            (80.0, 50.0)
        );
        assert_eq!(
            (res.children[2].rect.width, res.children[2].rect.height),
            (90.0, 70.0)
        );
    }

    #[test]
    fn equal_shares_from_zero_width_and_grow_with_padding_bases_42_and_58() {
        let vp = Size {
            width: 400.0,
            height: 300.0,
        };

        // Equal horizontal padding (0) -> 50 and 50.
        let equal = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(100.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    grow: 1.0,
                    ..Default::default()
                }),
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    grow: 1.0,
                    ..Default::default()
                }),
            ],
        };
        let eq_res = compute_layout(&equal, vp, |_, _| 0.0).unwrap();
        assert_eq!(eq_res.children[0].rect.width, 50.0);
        assert_eq!(eq_res.children[1].rect.width, 50.0);

        // RFC 0009 Flex sizing: horizontal paddings 0 and 16 (padding_x: 0 and 8) -> 42 and 58.
        let padded = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(100.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    padding_x: Some(0.0),
                    grow: 1.0,
                    ..Default::default()
                }),
                box_node(LayoutStyle {
                    width: Some(0.0),
                    height: Some(20.0),
                    padding_x: Some(8.0),
                    grow: 1.0,
                    ..Default::default()
                }),
            ],
        };
        let pad_res = compute_layout(&padded, vp, |_, _| 0.0).unwrap();
        assert_eq!(pad_res.children[0].rect.width, 42.0);
        assert_eq!(pad_res.children[1].rect.width, 58.0);
    }

    #[test]
    fn view_root_with_grow_fills_window_height() {
        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        let root = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                fill_width: true,
                fill_height: true,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![box_node(LayoutStyle {
                width: Some(120.0),
                grow: 1.0,
                ..Default::default()
            })],
        };
        let res = compute_layout(&root, viewport, |_, _| 0.0).unwrap();
        assert_eq!(res.children[0].rect.height, 300.0);
        assert_eq!(res.children[0].rect.y, 0.0);
    }

    #[test]
    fn unbounded_row_keeps_content_width_while_max_width_and_nested_min_width_zero_bound_it() {
        let vp = Size {
            width: 400.0,
            height: 300.0,
        };

        // 1. Row without width in a non-stretching Column keeps the sum of its items' base sizes (160).
        let row_items = || {
            vec![
                fixed_node(
                    LayoutStyle {
                        width: Some(80.0),
                        min_width: Some(0.0),
                        ..Default::default()
                    },
                    80.0,
                    20.0,
                ),
                fixed_node(
                    LayoutStyle {
                        width: Some(80.0),
                        min_width: Some(0.0),
                        ..Default::default()
                    },
                    80.0,
                    20.0,
                ),
            ]
        };
        let unbounded_col = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                width: Some(100.0),
                align_items: AlignItems::Center,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle {
                    direction: FlexDirection::Row,
                    ..Default::default()
                },
                leaf: LeafContent::None,
                children: row_items(),
            }],
        };
        let unbounded_res = compute_layout(&unbounded_col, vp, |_, _| 0.0).unwrap();
        assert_eq!(unbounded_res.children[0].rect.width, 160.0);
        assert_eq!(unbounded_res.children[0].children[0].rect.width, 80.0);
        assert_eq!(unbounded_res.children[0].children[1].rect.width, 80.0);

        // 2. With max_width: 100, the Row is bounded and its items shrink to 50 each.
        let bounded_col = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                width: Some(100.0),
                align_items: AlignItems::Center,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle {
                    direction: FlexDirection::Row,
                    max_width: Some(100.0),
                    ..Default::default()
                },
                leaf: LeafContent::None,
                children: row_items(),
            }],
        };
        let bounded_res = compute_layout(&bounded_col, vp, |_, _| 0.0).unwrap();
        assert_eq!(bounded_res.children[0].rect.width, 100.0);
        assert_eq!(bounded_res.children[0].children[0].rect.width, 50.0);
        assert_eq!(bounded_res.children[0].children[1].rect.width, 50.0);

        // 3. Inner Row with min_width: 0 as the only item of a 60px Row gets 60px and shrinks its items.
        let nested_row = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(60.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle {
                    direction: FlexDirection::Row,
                    min_width: Some(0.0),
                    ..Default::default()
                },
                leaf: LeafContent::None,
                children: row_items(),
            }],
        };
        let nested_res = compute_layout(&nested_row, vp, |_, _| 0.0).unwrap();
        assert_eq!(nested_res.children[0].rect.width, 60.0);
        assert_eq!(nested_res.children[0].children[0].rect.width, 30.0);
        assert_eq!(nested_res.children[0].children[1].rect.width, 30.0);
    }

    #[test]
    fn deep_tree_relays_measure_callback_to_calling_thread_and_unwinds_cleanly_on_panic() {
        let vp = Size {
            width: 80.0,
            height: 400.0,
        };
        let build_deep = || {
            let mut node = text_node(
                LayoutStyle::default(),
                7,
                Size {
                    width: 200.0,
                    height: 20.0,
                },
                Size {
                    width: 40.0,
                    height: 100.0,
                },
            );
            for _ in 0..36 {
                node = LayoutNodeSpec {
                    style: LayoutStyle {
                        direction: FlexDirection::Column,
                        width: Some(80.0),
                        align_items: AlignItems::Start,
                        ..Default::default()
                    },
                    leaf: LeafContent::None,
                    children: vec![node],
                };
            }
            node
        };

        let root = build_deep();
        let caller_tid = std::thread::current().id();
        let mut calls = 0usize;
        let res = compute_layout(&root, vp, |id, w| {
            assert_eq!(std::thread::current().id(), caller_tid);
            assert_eq!(id, 7);
            assert_eq!(w, 80.0);
            calls += 1;
            60.0
        })
        .unwrap();
        assert!(calls >= 1);
        let mut cursor = &res;
        while !cursor.children.is_empty() {
            cursor = &cursor.children[0];
        }
        assert_eq!(cursor.rect.width, 80.0);
        assert_eq!(cursor.rect.height, 60.0);
        assert_eq!(cursor.unrounded_content_width, Some(80.0));

        // Panicking in the callback on the deep path must let the worker exit cleanly and unwind.
        let panic_root = build_deep();
        let caught = std::panic::catch_unwind(move || {
            let _ = compute_layout(&panic_root, vp, |_, _| panic!("deliberate callback panic"));
        });
        assert!(caught.is_err());
    }

    #[test]
    fn scroll_container_starts_content_at_top_and_reports_zero_range_when_content_fits() {
        let vp = Size {
            width: 200.0,
            height: 200.0,
        };
        let scroll = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                padding_y: Some(10.0),
                width: Some(120.0),
                height: Some(160.0),
                scroll_container: true,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![box_node(LayoutStyle {
                width: Some(80.0),
                height: Some(30.0),
                ..Default::default()
            })],
        };
        let res = compute_layout(&scroll, vp, |_, _| 0.0).unwrap();
        assert_eq!(res.rect.height, 160.0);
        // Children start at the top padding edge rather than being centered vertically.
        assert_eq!(res.children[0].rect.y, 10.0);
        assert_eq!(res.scroll_height, 0.0);
        assert_eq!(res.children[0].scroll_height, 0.0);
    }

    #[test]
    fn scroll_container_shrinks_in_bounded_parent_on_both_axes() {
        // Bounded Column: ScrollView shrinks below its 300px children without explicit min_height(0).
        let tall_children: Vec<LayoutNodeSpec> = (0..3)
            .map(|_| {
                box_node(LayoutStyle {
                    width: Some(250.0),
                    height: Some(100.0),
                    shrink: 0.0,
                    ..Default::default()
                })
            })
            .collect();
        let bounded_col = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                width: Some(120.0),
                height: Some(150.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle {
                    direction: FlexDirection::Column,
                    grow: 1.0,
                    scroll_container: true,
                    ..Default::default()
                },
                leaf: LeafContent::None,
                children: tall_children.clone(),
            }],
        };
        let col_res = compute_layout(
            &bounded_col,
            Size {
                width: 400.0,
                height: 400.0,
            },
            |_, _| 0.0,
        )
        .unwrap();
        assert_eq!(col_res.scroll_height, 0.0);
        assert_eq!(col_res.children[0].rect.height, 150.0);
        assert_eq!(col_res.children[0].scroll_height, 150.0);

        // Bounded Row: automatic minimum width is 0, so the scroll container shrinks horizontally too.
        let bounded_row = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Row,
                width: Some(120.0),
                height: Some(150.0),
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle {
                    direction: FlexDirection::Column,
                    grow: 1.0,
                    scroll_container: true,
                    ..Default::default()
                },
                leaf: LeafContent::None,
                children: tall_children,
            }],
        };
        let row_res = compute_layout(
            &bounded_row,
            Size {
                width: 400.0,
                height: 400.0,
            },
            |_, _| 0.0,
        )
        .unwrap();
        assert_eq!(row_res.children[0].rect.width, 120.0);
    }

    #[test]
    fn content_sized_parent_grows_around_scroll_container() {
        let make_tree = |parent_min_height: Option<f32>| LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                fill_width: true,
                fill_height: true,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle {
                    direction: FlexDirection::Column,
                    min_height: parent_min_height,
                    ..Default::default()
                },
                leaf: LeafContent::None,
                children: vec![LayoutNodeSpec {
                    style: LayoutStyle {
                        direction: FlexDirection::Column,
                        scroll_container: true,
                        ..Default::default()
                    },
                    leaf: LeafContent::None,
                    children: vec![
                        box_node(LayoutStyle {
                            width: Some(100.0),
                            height: Some(120.0),
                            shrink: 0.0,
                            ..Default::default()
                        }),
                        box_node(LayoutStyle {
                            width: Some(100.0),
                            height: Some(120.0),
                            shrink: 0.0,
                            ..Default::default()
                        }),
                    ],
                }],
            }],
        };

        let vp = Size {
            width: 200.0,
            height: 150.0,
        };
        // Without min_height(0) or bounded height, the content-sized parent grows to 240px.
        let unbounded = compute_layout(&make_tree(None), vp, |_, _| 0.0).unwrap();
        assert_eq!(unbounded.children[0].rect.height, 240.0);
        assert_eq!(unbounded.children[0].children[0].rect.height, 240.0);
        assert_eq!(unbounded.children[0].children[0].scroll_height, 0.0);

        // Adding min_height(0) lets the parent shrink to the viewport (150px) and overflow scrolls.
        let bounded = compute_layout(&make_tree(Some(0.0)), vp, |_, _| 0.0).unwrap();
        assert_eq!(bounded.children[0].rect.height, 150.0);
        assert_eq!(bounded.children[0].children[0].rect.height, 150.0);
        assert_eq!(bounded.children[0].children[0].scroll_height, 90.0);
    }

    #[test]
    fn scroll_height_includes_bottom_padding_and_handles_exact_fit_and_overflow() {
        let vp = Size {
            width: 200.0,
            height: 200.0,
        };
        let make_scroll = |padding_y: f32, child_heights: &[f32]| LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                width: Some(100.0),
                height: Some(100.0),
                padding_y: Some(padding_y),
                gap: 0.0,
                scroll_container: true,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: child_heights
                .iter()
                .map(|&h| {
                    box_node(LayoutStyle {
                        width: Some(100.0),
                        height: Some(h),
                        shrink: 0.0,
                        ..Default::default()
                    })
                })
                .collect(),
        };

        // Top pad 12 + children (60 + 50) + bottom pad 12 = 134 > 100 => scroll_height = 34.
        let with_pad = compute_layout(&make_scroll(12.0, &[60.0, 50.0]), vp, |_, _| 0.0).unwrap();
        assert_eq!(with_pad.scroll_height, 34.0);
        assert_eq!(with_pad.children[0].rect.y, 12.0);
        assert_eq!(
            with_pad.children[1].rect.y + with_pad.children[1].rect.height,
            122.0
        );

        // Zero padding, exact fit: two 50px children in 100px viewport => scroll_height = 0.
        let exact = compute_layout(&make_scroll(0.0, &[50.0, 50.0]), vp, |_, _| 0.0).unwrap();
        assert_eq!(exact.scroll_height, 0.0);
        assert_eq!(exact.children[0].rect.y, exact.rect.y);
        assert_eq!(
            exact.children[1].rect.y + exact.children[1].rect.height - exact.scroll_height,
            exact.rect.y + exact.rect.height
        );

        // Zero padding, overflow: three 50px children in 100px viewport => scroll_height = 50.
        let overflow =
            compute_layout(&make_scroll(0.0, &[50.0, 50.0, 50.0]), vp, |_, _| 0.0).unwrap();
        assert_eq!(overflow.scroll_height, 50.0);
        assert_eq!(overflow.children[0].rect.y, overflow.rect.y);
        assert_eq!(
            overflow.children[2].rect.y + overflow.children[2].rect.height - overflow.scroll_height,
            overflow.rect.y + overflow.rect.height
        );
    }
}
