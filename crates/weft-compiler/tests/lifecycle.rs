//! RFC 0007 and RFC 0006 lifecycle compiler tests: lifecycle hook validation, duplicate hook
//! diagnostics, parameter mismatches, immutability and call errors, valid state/derived/inject/
//! callback usage, coexistence with fields, and IR action numbering.

use weft_compiler::analyze_source;
use weft_syntax::{Diagnostic, Span};

fn slice(src: &str, span: Span) -> &str {
    &src[span.start..span.end]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

fn by_code<'a>(diagnostics: &'a [Diagnostic], code: &str) -> Vec<&'a Diagnostic> {
    diagnostics.iter().filter(|d| d.code == code).collect()
}

#[test]
fn duplicate_hooks_report_name_duplicate_at_keyword_while_one_of_each_passes() {
    let ok_src = concat!(
        "component App {\n",
        "    state count: int = 0\n",
        "    on_unmount { count = 0 }\n",
        "    on_mount { count = 1 }\n",
        "    view { Text(\"{count}\") }\n",
        "}\n",
    );
    let ok_out = analyze_source(ok_src);
    assert!(
        ok_out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&ok_out.diagnostics).join(", ")
    );
    let program = ok_out.program.expect("program");
    let app = program.component(program.runnable_component().expect("runnable"));
    assert_eq!(app.on_mount().map(|id| id.index()), Some(0));
    assert_eq!(app.on_unmount().map(|id| id.index()), Some(1));

    let dup_src = concat!(
        "component Dup {\n",
        "    state count: int = 0\n",
        "    on_mount { count = 1 }\n",
        "    on_mount { count = 2 }\n",
        "    on_unmount { count = 3 }\n",
        "    on_unmount { count = 4 }\n",
        "    view { Text(\"{count}\") }\n",
        "}\n",
    );
    let dup_out = analyze_source(dup_src);
    assert!(dup_out.program.is_none());
    assert_eq!(
        codes(&dup_out.diagnostics),
        ["name.duplicate", "name.duplicate"]
    );
    assert_eq!(slice(dup_src, dup_out.diagnostics[0].span), "on_mount");
    assert_eq!(slice(dup_src, dup_out.diagnostics[1].span), "on_unmount");
    // Must point to the second keyword of each kind, not the first.
    let first_mount = dup_src.find("on_mount { count = 1 }").unwrap();
    let second_mount = dup_src.find("on_mount { count = 2 }").unwrap();
    assert!(dup_out.diagnostics[0].span.start > first_mount);
    assert_eq!(dup_out.diagnostics[0].span.start, second_mount);
    let first_unmount = dup_src.find("on_unmount { count = 3 }").unwrap();
    let second_unmount = dup_src.find("on_unmount { count = 4 }").unwrap();
    assert!(dup_out.diagnostics[1].span.start > first_unmount);
    assert_eq!(dup_out.diagnostics[1].span.start, second_unmount);
}

#[test]
fn hook_with_parameters_reports_type_mismatch_at_list_while_empty_params_pass() {
    let ok_src = concat!(
        "component EmptyParams {\n",
        "    state count: int = 0\n",
        "    on_mount || { count = 1 }\n",
        "    on_unmount | | { count = 2 }\n",
        "    view { Text(\"{count}\") }\n",
        "}\n",
    );
    let ok_out = analyze_source(ok_src);
    assert!(
        ok_out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&ok_out.diagnostics).join(", ")
    );
    assert!(ok_out.program.is_some());

    let bad_src = concat!(
        "component BadParams {\n",
        "    state count: int = 0\n",
        "    on_mount |x| { count = x }\n",
        "    on_unmount |a, b| { a = 1 }\n",
        "    view { Text(\"{count}\") }\n",
        "}\n",
    );
    let bad_out = analyze_source(bad_src);
    assert!(bad_out.program.is_none());
    let mismatches = by_code(&bad_out.diagnostics, "type.mismatch");
    assert_eq!(mismatches.len(), 2);
    assert_eq!(slice(bad_src, mismatches[0].span), "|x|");
    assert_eq!(slice(bad_src, mismatches[1].span), "|a, b|");
    // Body is still checked with parameters in scope: assigning to `a` reports `action.immutable`,
    // and reading `x` does not cascade `name.undefined`.
    let immut = by_code(&bad_out.diagnostics, "action.immutable");
    assert_eq!(immut.len(), 1);
    assert_eq!(slice(bad_src, immut[0].span), "a");
    assert_eq!(bad_out.diagnostics.len(), 3);
}

#[test]
fn hook_reports_action_immutable_for_prop_derived_inject_and_call_unknown() {
    let src = concat!(
        "context theme: string = \"light\"\n",
        "component App {\n",
        "    prop title: string = \"hi\"\n",
        "    prop on_done: action\n",
        "    state count: int = 0\n",
        "    derived doubled: int = count * 2\n",
        "    inject theme\n",
        "    on_mount {\n",
        "        title = \"nope\"\n",
        "        doubled = 4\n",
        "        theme = \"dark\"\n",
        "        count()\n",
        "    }\n",
        "    on_unmount {\n",
        "        on_done = 1\n",
        "        theme()\n",
        "        doubled()\n",
        "        title()\n",
        "    }\n",
        "    view { Text(title) }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.program.is_none());

    let immut: Vec<&str> = by_code(&out.diagnostics, "action.immutable")
        .iter()
        .map(|d| slice(src, d.span))
        .collect();
    assert_eq!(immut, ["title", "doubled", "theme", "on_done"]);

    let unknown_calls: Vec<&str> = by_code(&out.diagnostics, "call.unknown")
        .iter()
        .map(|d| slice(src, d.span))
        .collect();
    assert_eq!(unknown_calls, ["count", "theme", "doubled", "title"]);

    // Hook is a valid action position: no `action.context`.
    assert!(by_code(&out.diagnostics, "action.context").is_empty());
    assert_eq!(out.diagnostics.len(), immut.len() + unknown_calls.len());
}

#[test]
fn hook_may_assign_state_read_derived_and_inject_and_invoke_callback_prop() {
    let src = concat!(
        "context theme: string = \"light\"\n",
        "component Child {\n",
        "    prop on_event: action(string, float)\n",
        "    prop on_mount: action\n",
        "    state count: int = 1\n",
        "    derived doubled: int = count * 2\n",
        "    inject theme\n",
        "    on_mount {\n",
        "        count = count + 1\n",
        "        on_event(\"mount:{theme}:{doubled}\", doubled)\n",
        "        on_mount()\n",
        "    }\n",
        "    on_unmount {\n",
        "        on_event(\"unmount:{theme}:{doubled}\", count)\n",
        "    }\n",
        "    view {\n",
        "        Button(\"Click\", on_click: { count = count + 1 })\n",
        "    }\n",
        "}\n",
        "component App {\n",
        "    state log: list<string> = []\n",
        "    view {\n",
        "        Child(\n",
        "            on_event: |msg, v| { log = log.append(\"{msg}:{v}\") },\n",
        "            on_mount: { log = log.append(\"cb\") }\n",
        "        )\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let program = out.program.expect("program");
    let child = program
        .components()
        .iter()
        .find(|c| c.name() == "Child")
        .expect("Child");
    // View action (`on_click`) is a0; hook actions follow with `on_mount` = a1, `on_unmount` = a2.
    assert_eq!(child.actions().len(), 3);
    assert_eq!(child.on_mount().map(|id| id.index()), Some(1));
    assert_eq!(child.on_unmount().map(|id| id.index()), Some(2));
}

#[test]
fn hook_actions_number_after_view_actions_with_on_mount_before_on_unmount() {
    let src = concat!(
        "component App {\n",
        "    state n: int = 0\n",
        "    on_unmount { n = 99 }\n",
        "    on_mount { n = 1 }\n",
        "    view {\n",
        "        Column {\n",
        "            Button(\"A\", on_click: { n = n + 1 })\n",
        "            Button(\"B\", on_click: { n = n + 2 })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let program = out.program.expect("program");
    let app = program.component(program.runnable_component().expect("runnable"));
    assert_eq!(app.actions().len(), 4);
    assert_eq!(app.on_mount().map(|id| id.index()), Some(2));
    assert_eq!(app.on_unmount().map(|id| id.index()), Some(3));
    let printed = program.to_string();
    let a3_pos = printed.find("  action a3 ").expect("action a3");
    let mount_pos = printed.find("  hook on_mount a2 @").expect("hook on_mount");
    let unmount_pos = printed
        .find("  hook on_unmount a3 @")
        .expect("hook on_unmount");
    let node_pos = printed.find("  node n0 ").expect("node n0");
    assert!(a3_pos < mount_pos);
    assert!(mount_pos < unmount_pos);
    assert!(unmount_pos < node_pos);
}

#[test]
fn on_mount_and_on_unmount_compile_in_ordinary_name_positions() {
    let src = concat!(
        "style on_mount { padding: 4 }\n",
        "style on_unmount { padding: 8 }\n",
        "record R { on_mount: int = 1, on_unmount: int = 2 }\n",
        "component Child {\n",
        "    prop on_pick: action(int, int)\n",
        "    view { Text(\"c\") }\n",
        "}\n",
        "component App {\n",
        "    state xs: list<R> = [R()]\n",
        "    state total: int = 0\n",
        "    view {\n",
        "        Column.use(on_mount) {\n",
        "            for on_mount, on_unmount in xs {\n",
        "                Text(\"{on_unmount}\").use(on_unmount)\n",
        "            }\n",
        "            Child(on_pick: |on_mount, on_unmount| { total = on_mount + on_unmount })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    assert!(out.program.is_some());
}
