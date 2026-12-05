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
#[derive(Debug, Clone, Copy, PartialEq, Default)]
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
    pub fill_width: bool,
    pub fill_height: bool,
}

/// Input layout tree node passed into [`compute_layout`].
#[derive(Debug, Clone)]
pub struct LayoutNodeSpec {
    pub style: LayoutStyle,
    /// Intrinsic leaf size (e.g., measured text or button bounds) supplied via Taffy's measure
    /// callback while keeping unspecified axes `auto` so `align: stretch` works per CSS Flexbox.
    pub intrinsic_size: Option<Size>,
    pub children: Vec<LayoutNodeSpec>,
}

/// Computed absolute bounding box for each node in the layout tree.
#[derive(Debug, Clone)]
pub struct LayoutNodeResult {
    pub rect: Rect,
    pub children: Vec<LayoutNodeResult>,
}

/// Compute Flexbox layout for a UI tree inside `viewport` using `taffy`.
///
/// Returns an error if laying out a deep tree requires a larger worker stack and the operating
/// system cannot start the layout thread.
pub fn compute_layout(root: &LayoutNodeSpec, viewport: Size) -> Result<LayoutNodeResult, String> {
    let available = tf::Size {
        width: tf::AvailableSpace::Definite(viewport.width),
        height: tf::AvailableSpace::Definite(viewport.height),
    };
    compute_layout_with_available(root, available)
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

fn compute_layout_direct(
    root: &LayoutNodeSpec,
    available: tf::Size<tf::AvailableSpace>,
) -> LayoutNodeResult {
    let mut tree: TaffyTree<Option<Size>> = TaffyTree::new();
    let root_id = build_taffy_tree(&mut tree, root);

    tree.compute_layout_with_measure(
        root_id,
        available,
        |inputs, _node_id, node_context, style| {
            let intrinsic = node_context.and_then(|opt| *opt).unwrap_or(Size {
                width: 0.0,
                height: 0.0,
            });
            taffy::compute_leaf_layout(
                inputs,
                style,
                |_, _| 0.0,
                |known_dimensions, _available_space| tf::Size {
                    width: known_dimensions.width.unwrap_or(intrinsic.width),
                    height: known_dimensions.height.unwrap_or(intrinsic.height),
                },
            )
        },
    )
    .expect("taffy layout computation failed");

    extract_results(&tree, root_id, root)
}

fn compute_layout_with_available(
    root: &LayoutNodeSpec,
    available: tf::Size<tf::AvailableSpace>,
) -> Result<LayoutNodeResult, String> {
    if spec_depth_exceeds(root, DEEP_LAYOUT_DEPTH_THRESHOLD) {
        return std::thread::scope(|scope| {
            match std::thread::Builder::new()
                .name("weft-deep-layout".into())
                .stack_size(DEEP_LAYOUT_STACK_BYTES)
                .spawn_scoped(scope, move || compute_layout_direct(root, available))
            {
                Ok(handle) => match handle.join() {
                    Ok(result) => Ok(result),
                    Err(payload) => std::panic::resume_unwind(payload),
                },
                Err(err) => Err(format!("could not start layout thread: {err}")),
            }
        });
    }
    Ok(compute_layout_direct(root, available))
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
        flex_direction: match s.direction {
            FlexDirection::Row => tf::FlexDirection::Row,
            FlexDirection::Column => tf::FlexDirection::Column,
        },
        align_items: match s.align_items {
            AlignItems::Start => tf::AlignItems::FLEX_START,
            AlignItems::Center => tf::AlignItems::CENTER,
            AlignItems::End => tf::AlignItems::FLEX_END,
            AlignItems::Stretch => tf::AlignItems::STRETCH,
        },
        justify_content: match s.justify_content {
            JustifyContent::Start => tf::JustifyContent::FLEX_START,
            JustifyContent::Center => tf::JustifyContent::CENTER,
            JustifyContent::End => tf::JustifyContent::FLEX_END,
            JustifyContent::SpaceBetween => tf::JustifyContent::SPACE_BETWEEN,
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
        ..Default::default()
    }
}

fn build_taffy_tree(tree: &mut TaffyTree<Option<Size>>, root: &LayoutNodeSpec) -> tf::NodeId {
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
                    if spec.intrinsic_size.is_some() {
                        tree.new_leaf_with_context(taffy_style, spec.intrinsic_size)
                            .expect("taffy new_leaf_with_context failed")
                    } else {
                        tree.new_leaf(taffy_style).expect("taffy new_leaf failed")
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
    tree: &TaffyTree<Option<Size>>,
    root_id: tf::NodeId,
    root_spec: &LayoutNodeSpec,
) -> LayoutNodeResult {
    enum Task<'a> {
        Enter(tf::NodeId, &'a LayoutNodeSpec, f32, f32),
        Finish(Rect, usize),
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
                let taffy_children = tree.children(node_id).expect("missing taffy children");
                let count = taffy_children.len().min(spec.children.len());
                stack.push(Task::Finish(rect, count));
                for (cid, cspec) in taffy_children.into_iter().zip(spec.children.iter()).rev() {
                    stack.push(Task::Enter(cid, cspec, abs_x, abs_y));
                }
            }
            Task::Finish(rect, child_count) => {
                let split = results.len() - child_count;
                let children = results.split_off(split);
                results.push(LayoutNodeResult { rect, children });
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
        intrinsic_size: None,
        children: child_sizes
            .iter()
            .map(|&sz| LayoutNodeSpec {
                style: LayoutStyle::default(),
                intrinsic_size: Some(sz),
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
    let result = compute_layout_direct(&root, available);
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
            intrinsic_size: Some(Size {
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
            intrinsic_size: None,
            children: vec![leaf],
        };
        let result = compute_layout_with_available(&root, tf::Size::MAX_CONTENT).unwrap();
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
            intrinsic_size: None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle {
                    width: Some(200.0),
                    height: Some(100.0),
                    ..Default::default()
                },
                intrinsic_size: None,
                children: Vec::new(),
            }],
        };

        let result = compute_layout(
            &root,
            Size {
                width: 600.0,
                height: 400.0,
            },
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
            intrinsic_size: None,
            children: vec![
                // Auto width -> stretches to 300 - 24 = 276, keeps natural height 36
                LayoutNodeSpec {
                    style: LayoutStyle::default(),
                    intrinsic_size: Some(Size {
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
                    intrinsic_size: Some(Size {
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
            intrinsic_size: None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle::default(),
                intrinsic_size: Some(Size {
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
            intrinsic_size: None,
            children: vec![LayoutNodeSpec {
                style: LayoutStyle::default(),
                intrinsic_size: Some(Size {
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
}
