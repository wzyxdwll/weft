//! RFC 0007 context engine tests: context defaults, provider tables and sharing,
//! nearest-ancestor resolution, reactivity, same-batch reads, self-exclusion, slots and
//! forwarding, keyed loops, failing defaults, hot reload, shared charges, and cross-file identity.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use weft_compiler::{analyze_entry, analyze_source, MemoryResolver};
use weft_layout::Size;
use weft_render::{DisplayList, FontWeight, FrameStatus, PaintCommand};

use crate::coordinator::{FrameCoordinator, RenderStepOutcome};
use crate::frame::{prepare_frame, PreparedFrame, DEFAULT_MAX_FRAME_TEXT_BYTES};
use crate::live::{InstanceId, LiveComponent};
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{StringMemoryBudget, Value};

fn measure(label: &str, size: f32, _: FontWeight, _: Option<f32>) -> Size {
    Size {
        width: (label.len().max(1)) as f32 * size * 0.5,
        height: size * 1.25,
    }
}

fn viewport() -> Size {
    Size {
        width: 800.0,
        height: 600.0,
    }
}

fn try_live(src: &str) -> Result<LiveComponent, String> {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::new(program, comp)
}

fn live(src: &str) -> LiveComponent {
    try_live(src).expect("instantiate program")
}

fn live_with_budget(src: &str, budget: StringMemoryBudget) -> LiveComponent {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    let comp = program.runnable_component().expect("runnable component");
    LiveComponent::instantiate(program, comp, budget, Default::default())
        .expect("instantiate program with budget")
}

fn revision(src: &str) -> Revision {
    let analysis = analyze_source(src);
    let codes: Vec<&str> = analysis.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.is_empty(),
        "unexpected diagnostics: {}",
        codes.join(", ")
    );
    let program = Arc::new(analysis.program.expect("validated program"));
    Revision::new("entry.wf".into(), program).expect("runnable component")
}

fn prep(live: &mut LiveComponent) -> PreparedFrame {
    prepare_frame(live, viewport(), DEFAULT_MAX_FRAME_TEXT_BYTES, measure).expect("prepare frame")
}

fn render_ok(host: &mut FrameCoordinator) -> DisplayList {
    let mut submitted = DisplayList::default();
    let mut errors = Vec::new();
    let outcome = host.render_step_with_diag(
        viewport(),
        measure,
        |list| {
            submitted = list.clone();
            Ok(FrameStatus::Rendered)
        },
        &mut errors,
    );
    assert!(
        matches!(outcome, RenderStepOutcome::Continue { .. }),
        "unexpected outcome, diag: {}",
        String::from_utf8_lossy(&errors)
    );
    assert!(
        errors.is_empty(),
        "unexpected frame error: {}",
        String::from_utf8_lossy(&errors)
    );
    submitted
}

fn click_ok(host: &mut FrameCoordinator, button: usize) {
    let rect = host.hit_buttons[button].rect;
    host.on_cursor_moved(
        f64::from(rect.x + rect.width * 0.5),
        f64::from(rect.y + rect.height * 0.5),
        1.0,
    );
    host.on_mouse_pressed();
    let mut errors = Vec::new();
    assert!(
        host.on_mouse_released(&mut errors),
        "click failed: {}",
        String::from_utf8_lossy(&errors)
    );
    assert!(errors.is_empty(), "{}", String::from_utf8_lossy(&errors));
}

fn draw_texts(list: &DisplayList) -> Vec<String> {
    list.commands()
        .iter()
        .filter_map(|cmd| match cmd {
            PaintCommand::DrawText { text, .. } => Some(text.to_string()),
            _ => None,
        })
        .collect()
}

fn prepared_texts(frame: &PreparedFrame) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack: Vec<_> = frame.roots().collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if let Some(text) = node.label_text() {
            out.push(text.to_owned());
        }
        let children: Vec<_> = node.children().collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    out
}

#[test]
fn nearest_provider_shadows_ancestors_default_falls_back_and_non_providers_share_tables() {
    let src = concat!(
        "context theme: string = \"default\"\n",
        "component App {\n",
        "    view {\n",
        "        Column {\n",
        "            Reader()\n",
        "            Top()\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Top {\n",
        "    provide theme = \"top\"\n",
        "    view {\n",
        "        Column {\n",
        "            Reader()\n",
        "            PassThrough {\n",
        "                Middle()\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Middle {\n",
        "    provide theme = \"middle\"\n",
        "    view {\n",
        "        Column {\n",
        "            PassThrough { Reader() }\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component PassThrough {\n",
        "    view {\n",
        "        Column {\n",
        "            Reader()\n",
        "            slot\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Reader {\n",
        "    inject theme\n",
        "    view { Text(theme) }\n",
        "}\n",
    );
    let mut host = FrameCoordinator::new(live(src));
    let dl = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl),
        ["default", "top", "top", "middle", "middle"]
    );

    // Every non-providing instance shares its rendering parent's provider table via Rc.
    let live = &host.component;
    for (id, inst) in live.instances.iter() {
        if id == InstanceId::ROOT {
            continue;
        }
        let comp = live.program.component(inst.component_id);
        let parent = live.instance(inst.rendering_parent.expect("parent"));
        if comp.provides().is_empty() {
            assert!(
                Rc::ptr_eq(&inst.providers, &parent.providers),
                "component `{}` provides nothing and must share parent's provider table",
                comp.name()
            );
        } else {
            assert!(
                !Rc::ptr_eq(&inst.providers, &parent.providers),
                "component `{}` provides a context and must have its own table",
                comp.name()
            );
        }
    }
}

#[test]
fn context_default_evaluates_once_per_generation_and_can_use_record_defaults() {
    let src = concat!(
        "record Theme { name: string = \"solar\", size: int = 14 }\n",
        "context theme: Theme = Theme(name: \"custom\")\n",
        "context implicit_theme: Theme\n",
        "component App {\n",
        "    view {\n",
        "        Column {\n",
        "            Leaf()\n",
        "            Leaf()\n",
        "            Leaf()\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Leaf {\n",
        "    inject theme\n",
        "    inject implicit_theme\n",
        "    view {\n",
        "        Column {\n",
        "            Text(theme.name)\n",
        "            Text(theme.size)\n",
        "            Text(implicit_theme.name)\n",
        "            Text(implicit_theme.size)\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let mut comp = live(src);
    // Two contexts evaluated once at generation instantiation, before any child exists.
    assert_eq!(comp.context_default_eval_count(), 2);
    // Two record field defaults evaluated once too.
    assert_eq!(comp.record_default_eval_count(), 2);
    // Stored defaults are charged to the generation totals (not to the root instance):
    // `Theme.name` ("solar", 5 bytes), `theme` (2 fields + "custom", 6 bytes), and
    // `implicit_theme` (2 fields sharing "solar") => 11 generation bytes, 4 cells, 0 root bytes.
    assert_eq!(comp.string_budget.generation.retained_string_bytes(), 11);
    assert_eq!(comp.string_budget.generation.retained_cells(), 4);
    assert_eq!(comp.string_budget.retained(), 0);

    let frame = prep(&mut comp);
    comp.commit_preparation();
    // Instantiating three Leaf instances does not re-evaluate defaults.
    assert_eq!(comp.context_default_eval_count(), 2);
    assert_eq!(comp.record_default_eval_count(), 2);
    assert_eq!(
        prepared_texts(&frame),
        [
            "custom", "14", "solar", "14", "custom", "14", "solar", "14", "custom", "14", "solar",
            "14",
        ]
    );
    // Reading stored defaults in view expressions retains nothing in any instance.
    assert_eq!(comp.string_budget.generation.retained_string_bytes(), 11);
    assert_eq!(comp.string_budget.generation.retained_cells(), 4);
    assert_eq!(comp.string_budget.retained(), 0);
}

#[test]
fn reactivity_updates_injected_label_and_observes_writes_in_same_batch() {
    let src = concat!(
        "context theme: string = \"light\"\n",
        "component App {\n",
        "    state mode: string = \"day\"\n",
        "    provide theme = mode\n",
        "    view {\n",
        "        Column {\n",
        "            Button(\"toggle\", on_click: { mode = \"dusk\" })\n",
        "            Child(change: { mode = \"night\" })\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Child {\n",
        "    prop change: action\n",
        "    inject theme\n",
        "    state seen: string = \"none\"\n",
        "    derived banner: string = \"t={theme},s={seen}\"\n",
        "    view {\n",
        "        Column {\n",
        "            Text(banner)\n",
        "            Button(\"sync\", on_click: {\n",
        "                change()\n",
        "                seen = theme\n",
        "            })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let mut host = FrameCoordinator::new(live(src));
    let dl0 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl0), ["toggle", "t=day,s=none", "sync"]);

    // 1. Writing the provider's state updates the child's injected field and rendered label.
    click_ok(&mut host, 0);
    let dl1 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl1), ["toggle", "t=dusk,s=none", "sync"]);

    // 2. Child action `{ change(), seen = theme }` observes the new provided value in the
    //    same reactive batch before any frame is prepared.
    click_ok(&mut host, 1);
    let dl2 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl2), ["toggle", "t=night,s=night", "sync"]);
}

#[test]
fn self_exclusion_increments_injected_depth_across_three_levels() {
    let src = concat!(
        "context depth: int = 0\n",
        "component App {\n",
        "    view {\n",
        "        Level {\n",
        "            Level {\n",
        "                Level {\n",
        "                    Leaf()\n",
        "                }\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Level {\n",
        "    inject depth\n",
        "    provide depth = depth + 1\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"L:{depth}\")\n",
        "            slot\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Leaf {\n",
        "    inject depth\n",
        "    view { Text(\"Leaf:{depth}\") }\n",
        "}\n",
    );
    let mut comp = live(src);
    let frame = prep(&mut comp);
    comp.commit_preparation();
    assert_eq!(prepared_texts(&frame), ["L:0", "L:1", "L:2", "Leaf:3"]);
}

#[test]
fn slots_example_separates_lexical_caller_injection_from_rendering_parent_injection() {
    // Exact RFC 0007 Slots / Scope example:
    // Caller injects "light" and writes `Panel { Text(theme) Consumer() }`.
    // Panel provides "dark". Text shows "light"; Consumer finds Panel and gets "dark".
    let src = concat!(
        "context theme: string = \"light\"\n",
        "component App {\n",
        "    inject theme\n",
        "    view {\n",
        "        Panel {\n",
        "            Text(\"caller:{theme}\")\n",
        "            Consumer()\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Panel {\n",
        "    provide theme = \"dark\"\n",
        "    view {\n",
        "        Column {\n",
        "            slot\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Consumer {\n",
        "    inject theme\n",
        "    view { Text(\"consumer:{theme}\") }\n",
        "}\n",
    );
    let mut comp = live(src);
    let frame = prep(&mut comp);
    comp.commit_preparation();
    assert_eq!(prepared_texts(&frame), ["caller:light", "consumer:dark"]);
}

#[test]
fn forwarded_slot_content_resolves_to_inner_outlet_provider_b_not_a() {
    // RFC 0007 Slots / Forwarding: App passes Consumer() to A; A's view is `B { slot }`.
    // Consumer's rendering parent is B, so it sees B's value, not A's.
    let src = concat!(
        "context theme: string = \"default\"\n",
        "component App {\n",
        "    view {\n",
        "        A {\n",
        "            Consumer()\n",
        "            slot(alt) { Consumer() }\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component A {\n",
        "    provide theme = \"from-A\"\n",
        "    view {\n",
        "        Column {\n",
        "            B { slot }\n",
        "            BPassThrough { slot(alt) }\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component B {\n",
        "    provide theme = \"from-B\"\n",
        "    view {\n",
        "        Column {\n",
        "            slot\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component BPassThrough {\n",
        "    view {\n",
        "        Column {\n",
        "            slot\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Consumer {\n",
        "    inject theme\n",
        "    view { Text(theme) }\n",
        "}\n",
    );
    let mut comp = live(src);
    let frame = prep(&mut comp);
    comp.commit_preparation();
    // Default slot forwarded through A to B sees B; named slot forwarded through A to
    // non-providing BPassThrough inherits A.
    assert_eq!(prepared_texts(&frame), ["from-B", "from-A"]);
}

#[test]
fn keyed_for_items_inject_and_follow_provider_updates() {
    let src = concat!(
        "context prefix: string = \"init\"\n",
        "component App {\n",
        "    state p: string = \"v1\"\n",
        "    state items: list<string> = [\"a\", \"b\"]\n",
        "    provide prefix = p\n",
        "    view {\n",
        "        Column {\n",
        "            Button(\"set-prefix\", on_click: { p = \"v2\" })\n",
        "            Button(\"reverse\", on_click: { items = [\"b\", \"a\", \"c\"] })\n",
        "            for name in items key name {\n",
        "                Item(name: name)\n",
        "            }\n",
        "        }\n",
        "    }\n",
        "}\n",
        "component Item {\n",
        "    prop name: string\n",
        "    inject prefix\n",
        "    state clicks: int = 0\n",
        "    view {\n",
        "        Button(\"{prefix}:{name}:{clicks}\", on_click: { clicks = clicks + 1 })\n",
        "    }\n",
        "}\n",
    );
    let mut host = FrameCoordinator::new(live(src));
    let dl0 = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl0),
        ["set-prefix", "reverse", "v1:a:0", "v1:b:0"]
    );

    // Click item "b" (button index 3), then update the provided prefix.
    click_ok(&mut host, 3);
    click_ok(&mut host, 0);
    let dl1 = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl1),
        ["set-prefix", "reverse", "v2:a:0", "v2:b:1"]
    );

    // Reorder and add "c": surviving instances keep state and new item "c" sees "v2".
    click_ok(&mut host, 1);
    let dl2 = render_ok(&mut host);
    assert_eq!(
        draw_texts(&dl2),
        ["set-prefix", "reverse", "v2:b:1", "v2:a:0", "v2:c:0"]
    );
}

#[test]
fn failing_context_default_fails_instantiation_even_when_unused_and_keeps_generation_on_reload() {
    let unused_fail = concat!(
        "context unused: int = 1 / (1 - 1)\n",
        "component App { state n: int = 0 view { Text(\"{n}\") } }\n",
    );
    let err = try_live(unused_fail)
        .err()
        .expect("expected default failure");
    assert!(
        err.starts_with("default of context `unused` failed: "),
        "unexpected error message: {err}"
    );
    assert!(err.contains("division by zero"), "unexpected error: {err}");

    // Reload whose new context default fails keeps the current generation interactive.
    let v1 = concat!(
        "context tag: int = 10\n",
        "component App {\n",
        "    inject tag\n",
        "    state count: int = 1\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"{tag}:{count}\")\n",
        "            Button(\"inc\", on_click: { count = count + 1 })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let v2_bad = concat!(
        "context tag: int = 1 / (2 - 2)\n",
        "component App {\n",
        "    inject tag\n",
        "    state count: int = 1\n",
        "    view {\n",
        "        Column {\n",
        "            Text(\"{tag}:{count}\")\n",
        "            Button(\"inc\", on_click: { count = count + 1 })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let mut host = FrameCoordinator::from_revision(revision(v1)).expect("v1");
    let dl0 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl0), ["10:1", "inc"]);

    click_ok(&mut host, 0);
    let dl1 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl1), ["10:2", "inc"]);

    host.accept_reload(ReloadUpdate::Ready(revision(v2_bad)));
    let mut submitted = DisplayList::default();
    let mut errors = Vec::new();
    let outcome = host.render_step_with_diag(
        viewport(),
        measure,
        |list| {
            submitted = list.clone();
            Ok(FrameStatus::Rendered)
        },
        &mut errors,
    );
    assert!(matches!(outcome, RenderStepOutcome::Continue { .. }));
    let diag = String::from_utf8(errors).unwrap();
    assert!(
        diag.contains("default of context `tag` failed: "),
        "expected reload diagnostic naming context `tag`, got: {diag}"
    );
    // Current generation stayed active with state preserved.
    assert_eq!(draw_texts(&submitted), ["10:2", "inc"]);

    // Subsequent clicks still work on the preserved generation.
    click_ok(&mut host, 0);
    let dl2 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl2), ["10:3", "inc"]);
}

#[test]
fn hot_reload_rebuilds_provide_and_migrates_injecting_component_state() {
    let v1 = concat!(
        "context theme: string = \"default\"\n",
        "component App {\n",
        "    provide theme = \"light\"\n",
        "    view { Child() }\n",
        "}\n",
        "component Child {\n",
        "    inject theme\n",
        "    state clicks: int = 0\n",
        "    view {\n",
        "        Button(\"{theme}:{clicks}\", on_click: { clicks = clicks + 1 })\n",
        "    }\n",
        "}\n",
    );
    let v2 = concat!(
        "context theme: string = \"default\"\n",
        "component App {\n",
        "    provide theme = \"dark\"\n",
        "    view { Child() }\n",
        "}\n",
        "component Child {\n",
        "    inject theme\n",
        "    state clicks: int = 0\n",
        "    view {\n",
        "        Button(\"{theme}:{clicks}\", on_click: { clicks = clicks + 1 })\n",
        "    }\n",
        "}\n",
    );

    let mut host = FrameCoordinator::from_revision(revision(v1)).expect("v1");
    let dl0 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl0), ["light:0"]);

    click_ok(&mut host, 0);
    click_ok(&mut host, 0);
    let dl1 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl1), ["light:2"]);

    host.accept_reload(ReloadUpdate::Ready(revision(v2)));
    let dl2 = render_ok(&mut host);
    // Edited provide reaches Child while Child's `clicks` state migrated.
    assert_eq!(draw_texts(&dl2), ["dark:2"]);
}

#[test]
fn provided_string_injected_by_100_children_is_charged_once() {
    let payload = "x".repeat(4096);
    let ids = (0..100)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let src = format!(
        concat!(
            "context shared: string = \"\"\n",
            "component App {{\n",
            "    state seed: string = \"{payload}\"\n",
            "    state ids: list<int> = [{ids}]\n",
            "    provide shared = seed\n",
            "    view {{\n",
            "        Column {{\n",
            "            for i in ids key i {{\n",
            "                Child()\n",
            "            }}\n",
            "        }}\n",
            "    }}\n",
            "}}\n",
            "component Child {{\n",
            "    inject shared\n",
            "    derived alias = shared\n",
            "    view {{ Text(\"ok\") }}\n",
            "}}\n",
        ),
        payload = payload,
        ids = ids
    );
    // Use a tight per-instance and generation budget that fits the single 4 KiB string once
    // (100 separate copies would need 400 KiB and fail).
    let budget = StringMemoryBudget::new(16 * 1024, 16 * 1024);
    let mut comp = live_with_budget(&src, budget);
    let _frame = prep(&mut comp);
    comp.commit_preparation();
    assert_eq!(comp.live_instance_count(), 101);
    assert_eq!(
        comp.string_budget.generation.retained_string_bytes(),
        payload.len()
    );
    assert_eq!(comp.string_budget.retained(), payload.len());

    // Also test when the `provide` memo itself allocates the string (not just aliases `state`).
    let half = "y".repeat(2048);
    let alloc_src = format!(
        concat!(
            "context shared: string = \"\"\n",
            "component App {{\n",
            "    state part: string = \"{half}\"\n",
            "    state ids: list<int> = [{ids}]\n",
            "    provide shared = \"{{part}}{{part}}\"\n",
            "    view {{\n",
            "        Column {{\n",
            "            for i in ids key i {{\n",
            "                Child()\n",
            "            }}\n",
            "        }}\n",
            "    }}\n",
            "}}\n",
            "component Child {{\n",
            "    inject shared\n",
            "    derived alias = shared\n",
            "    view {{ Text(\"ok\") }}\n",
            "}}\n",
        ),
        half = half,
        ids = ids
    );
    let budget2 = StringMemoryBudget::new(16 * 1024, 16 * 1024);
    let mut comp2 = live_with_budget(&alloc_src, budget2);
    let _frame2 = prep(&mut comp2);
    comp2.commit_preparation();
    assert_eq!(comp2.live_instance_count(), 101);
    // `part` (2048 bytes) + `provide shared` (4096 bytes) = 6144 bytes total, charged once.
    assert_eq!(
        comp2.string_budget.generation.retained_string_bytes(),
        half.len() + half.len() * 2
    );
}

#[test]
fn contexts_with_same_name_in_different_files_stay_isolated_at_runtime() {
    let resolver = MemoryResolver {
        files: [
            (
                "app.wf".into(),
                concat!(
                    "import \"other.wf\" { OtherReader }\n",
                    "context theme: string = \"app-default\"\n",
                    "component App {\n",
                    "    provide theme = \"app-provided\"\n",
                    "    view {\n",
                    "        Column {\n",
                    "            AppReader()\n",
                    "            OtherReader()\n",
                    "        }\n",
                    "    }\n",
                    "}\n",
                    "component AppReader {\n",
                    "    inject theme\n",
                    "    view { Text(\"app:{theme}\") }\n",
                    "}\n",
                )
                .into(),
            ),
            (
                "other.wf".into(),
                concat!(
                    "context theme: string = \"other-default\"\n",
                    "pub component OtherReader {\n",
                    "    inject theme\n",
                    "    view { Text(\"other:{theme}\") }\n",
                    "}\n",
                )
                .into(),
            ),
        ]
        .into(),
    };
    let analysis = analyze_entry(&resolver, Path::new("app.wf")).unwrap();
    assert!(analysis.diagnostics.is_empty());
    let program = Arc::new(analysis.program.expect("program"));
    let comp_id = program.runnable_component().expect("runnable");
    let mut comp = LiveComponent::new(program, comp_id).expect("instantiate");
    let frame = prep(&mut comp);
    comp.commit_preparation();
    assert_eq!(
        prepared_texts(&frame),
        ["app:app-provided", "other:other-default"]
    );
    let app_reader_id = comp
        .instances
        .iter()
        .find(|(_, inst)| comp.program.component(inst.component_id).name() == "AppReader")
        .map(|(id, _)| id)
        .expect("AppReader instance");
    assert_eq!(
        comp.instance_field_value(app_reader_id, "theme"),
        Ok(Value::String("app-provided".into()))
    );
}

#[test]
fn provide_string_memo_participates_in_quota_reclaim_and_cleans_up_on_disposal() {
    // Generation limit = 8192 bytes, instance limit = 8192 bytes.
    // App has `state seed` (2048 bytes) and `state extra` (0 bytes).
    // Provider has `provide banner = "{seed}{seed}"` (4096 bytes) -> total 6144 bytes.
    // Clicking "reclaim" sets `seed = "x"` (1 byte; marks `provide banner` dirty while it still
    // holds 4096 bytes) and `extra = 5000 bytes`. Without reclaiming Provider's dirty
    // `provide banner` memo, 1 + 4096 + 5000 = 9097 > 8192 would fail. With reclaim, Provider's
    // `provide banner` shrinks to `"xx"` (2 bytes), so 1 + 2 + 5000 = 5003 <= 8192 succeeds.
    let half = "z".repeat(2048);
    let extra_payload = "e".repeat(5000);
    let reclaim_src = format!(
        concat!(
            "context banner: string = \"\"\n",
            "component App {{\n",
            "    state show: bool = true\n",
            "    state seed: string = \"{half}\"\n",
            "    state extra: string = \"\"\n",
            "    view {{\n",
            "        Column {{\n",
            "            Button(\"reclaim\", on_click: {{ seed = \"x\" extra = \"{extra}\" }})\n",
            "            Button(\"hide\", on_click: {{ show = false }})\n",
            "            if show {{\n",
            "                Provider(seed: seed)\n",
            "            }}\n",
            "        }}\n",
            "    }}\n",
            "}}\n",
            "component Provider {{\n",
            "    prop seed: string\n",
            "    provide banner = \"{{seed}}{{seed}}\"\n",
            "    view {{ Reader() }}\n",
            "}}\n",
            "component Reader {{\n",
            "    inject banner\n",
            "    view {{ Text(banner) }}\n",
            "}}\n",
        ),
        half = half,
        extra = extra_payload
    );
    let gen = crate::value::GenerationBudget::with_limits(8192, 1024);
    let budget = StringMemoryBudget::for_instance(8192, 8192, gen);
    let mut host = FrameCoordinator::new(live_with_budget(&reclaim_src, budget));
    let dl0 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl0)[2], format!("{half}{half}"));
    // Provider's `provide banner` and `prop seed` are registered as string memos.
    let provider_id = host
        .component
        .instances
        .iter()
        .find(|(_, inst)| host.component.program.component(inst.component_id).name() == "Provider")
        .map(|(id, _)| id)
        .expect("Provider instance");
    assert!(host.component.string_memo_owners().contains(&provider_id));

    // Clicking "reclaim" must succeed by reclaiming Provider's dirty `provide banner` string memo.
    click_ok(&mut host, 0);
    let dl1 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl1)[2], "xx");

    // Hiding Provider disposes it and removes its string memos from the generation table.
    click_ok(&mut host, 1);
    let dl2 = render_ok(&mut host);
    assert_eq!(draw_texts(&dl2), ["reclaim", "hide"]);
    assert!(!host.component.is_instance_alive(provider_id));
    assert!(!host.component.string_memo_owners().contains(&provider_id));
}
