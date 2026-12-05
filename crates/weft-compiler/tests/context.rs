//! RFC 0007 context compiler tests: `context` declarations and imports, `provide`, `inject`,
//! namespace rules, diagnostics with spans, no-cascade rules, identity across files, and IR order.

use std::path::Path;

use weft_compiler::{analyze_entry, analyze_source, MemoryResolver};
use weft_syntax::{Diagnostic, FieldKind, Span};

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
fn context_type_and_default_diagnostics_report_exact_spans() {
    let src = concat!(
        "record Req { id: int }\n",
        "context bad_act: action\n",
        "context bad_act_params: action(int)\n",
        "context bad_req: Req\n",
        "context bad_unknown: Nope\n",
        "context bad_mismatch: int = \"nope\"\n",
        "context bad_name: int = missing_const\n",
        "component App { view { Text(\"ok\") } }\n",
    );
    let out = analyze_source(src);
    assert!(out.program.is_none());

    let act_diags = by_code(&out.diagnostics, "action.context");
    assert_eq!(act_diags.len(), 2);
    assert_eq!(slice(src, act_diags[0].span), "action");
    assert_eq!(slice(src, act_diags[1].span), "action(int)");

    let init_diags = by_code(&out.diagnostics, "field.initializer");
    assert_eq!(init_diags.len(), 1);
    assert_eq!(slice(src, init_diags[0].span), "context bad_req: Req");

    let unknown_diags = by_code(&out.diagnostics, "type.unknown");
    assert_eq!(unknown_diags.len(), 1);
    assert_eq!(slice(src, unknown_diags[0].span), "Nope");

    let mismatch_diags = by_code(&out.diagnostics, "type.mismatch");
    assert_eq!(mismatch_diags.len(), 1);
    assert_eq!(
        slice(src, mismatch_diags[0].span),
        "context bad_mismatch: int = \"nope\""
    );

    let undef_diags = by_code(&out.diagnostics, "name.undefined");
    assert_eq!(undef_diags.len(), 1);
    assert_eq!(slice(src, undef_diags[0].span), "missing_const");

    // Type nesting depth limit (> 32) also applies to context annotations.
    let deep = format!(
        "context deep: {}int{}\ncomponent App {{ view {{ Text(\"ok\") }} }}\n",
        "list<".repeat(33),
        ">".repeat(33)
    );
    let deep_out = analyze_source(&deep);
    assert_eq!(codes(&deep_out.diagnostics), ["type.depth"]);
}

#[test]
fn context_default_and_provide_support_coercion_and_expected_list_types() {
    let src = concat!(
        "record Point { x: float = 0, y: float = 0 }\n",
        "context ratio: float = 7 / 2\n",
        "context nums: list<float> = [1, 2.5]\n",
        "context origin: Point\n",
        "context empty: list<int> = []\n",
        "component App {\n",
        "    state ratio: int = 5\n",
        "    inject nums\n",
        "    derived count = nums.len()\n",
        "    provide ratio = ratio\n",
        "    provide nums = []\n",
        "    provide empty = [count]\n",
        "    view { Text(\"{count}\") }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let program = out.program.expect("program");
    assert_eq!(program.contexts().len(), 4);
    assert!(program.contexts()[2].default().is_none());
    let app = program.component(program.runnable_component().unwrap());
    assert_eq!(app.fields()[0].context(), None);
    assert_eq!(app.fields()[1].kind(), FieldKind::Inject);
    assert_eq!(app.fields()[1].context(), Some(program.contexts()[1].id()));
    assert_eq!(app.fields()[2].context(), None);
    assert_eq!(app.provides().len(), 3);
    assert_eq!(app.provides()[0].context(), program.contexts()[0].id());
}

#[test]
fn provide_and_inject_resolve_only_contexts_and_report_name_and_type_errors() {
    let src = concat!(
        "record Rec { id: int = 1 }\n",
        "style St { padding: 4 }\n",
        "context theme: string = \"light\"\n",
        "component Helper { view { Text(\"h\") } }\n",
        "component App {\n",
        "    state local_val: string = \"x\"\n",
        "    inject missing_ctx\n",
        "    inject Rec\n",
        "    inject St\n",
        "    inject Helper\n",
        "    inject theme\n",
        "    state bad_init: string = theme\n",
        "    prop bad_prop: string = theme\n",
        "    provide missing_prov = 1\n",
        "    provide Rec = 1\n",
        "    provide St = 1\n",
        "    provide Helper = 1\n",
        "    provide local_val = \"y\"\n",
        "    provide theme = 42\n",
        "    view { Text(theme) }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.program.is_none());

    let undef_slices: Vec<&str> = by_code(&out.diagnostics, "name.undefined")
        .iter()
        .map(|d| slice(src, d.span))
        .collect();
    assert_eq!(
        undef_slices,
        [
            "missing_ctx",
            "Rec",
            "St",
            "Helper",
            "theme",
            "theme",
            "missing_prov",
            "Rec",
            "St",
            "Helper",
            "local_val",
        ]
    );

    let mismatch = by_code(&out.diagnostics, "type.mismatch");
    assert_eq!(mismatch.len(), 1);
    assert_eq!(slice(src, mismatch[0].span), "provide theme = 42");

    // Verify no unexpected codes were produced.
    assert_eq!(
        out.diagnostics.len(),
        undef_slices.len() + mismatch.len(),
        "unexpected extra diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
}

#[test]
fn duplicate_names_across_contexts_records_provides_injects_loops_and_params() {
    // 1. Two contexts, and a context repeating a record.
    let ns_src = concat!(
        "context dup: int = 1\n",
        "context dup: string = \"x\"\n",
        "record Rec { x: int = 1 }\n",
        "context Rec: int = 2\n",
        "component App { view { Text(\"ok\") } }\n",
    );
    let ns_out = analyze_source(ns_src);
    assert_eq!(
        codes(&ns_out.diagnostics),
        ["name.duplicate", "name.duplicate"]
    );
    assert_eq!(slice(ns_src, ns_out.diagnostics[0].span), "dup");
    assert_eq!(slice(ns_src, ns_out.diagnostics[1].span), "Rec");

    // 2. Two provides of one context, inject repeating a field, two injects of one context,
    //    and a loop name and callback parameter repeating an injected name.
    let comp_src = concat!(
        "context theme: string = \"light\"\n",
        "context accent: string = \"blue\"\n",
        "component Child {\n",
        "    prop on_pick: action(int)\n",
        "    view { Text(\"c\") }\n",
        "}\n",
        "component App {\n",
        "    state theme: string = \"local\"\n",
        "    state xs: list<int> = [1, 2]\n",
        "    inject theme\n",
        "    inject accent\n",
        "    inject accent\n",
        "    provide theme = \"a\"\n",
        "    provide theme = \"b\"\n",
        "    view {\n",
        "        Column {\n",
        "            for accent in xs { Text(\"{accent}\") }\n",
        "            Child(on_pick: |accent| { theme = \"c\" })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let comp_out = analyze_source(comp_src);
    let dup_diags = by_code(&comp_out.diagnostics, "name.duplicate");
    let dup_slices: Vec<&str> = dup_diags.iter().map(|d| slice(comp_src, d.span)).collect();
    assert_eq!(
        dup_slices,
        ["inject theme", "inject accent", "theme", "accent", "accent",]
    );
    // The second `provide theme = "b"` must point to the second `theme`, not the first.
    let first_provide = comp_src.find("provide theme = \"a\"").unwrap();
    let second_provide = comp_src.find("provide theme = \"b\"").unwrap();
    assert!(dup_diags[2].span.start > first_provide);
    assert!(dup_diags[2].span.start >= second_provide);
}

#[test]
fn injected_field_is_immutable_in_actions_and_not_callable() {
    let src = concat!(
        "context theme: string = \"light\"\n",
        "component Child {\n",
        "    prop on_done: action\n",
        "    view { Button(\"go\", on_click: on_done) }\n",
        "}\n",
        "component App {\n",
        "    inject theme\n",
        "    view {\n",
        "        Column {\n",
        "            Button(\"a\", on_click: {\n",
        "                theme = \"dark\"\n",
        "                theme()\n",
        "            })\n",
        "            Child(on_done: {\n",
        "                theme = \"other\"\n",
        "            })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(out.program.is_none());

    let imm = by_code(&out.diagnostics, "action.immutable");
    assert_eq!(imm.len(), 2);
    assert_eq!(slice(src, imm[0].span), "theme");
    assert_eq!(slice(src, imm[1].span), "theme");
    assert_ne!(imm[0].span, imm[1].span);

    let call = by_code(&out.diagnostics, "call.unknown");
    assert_eq!(call.len(), 1);
    assert_eq!(slice(src, call[0].span), "theme");

    assert_eq!(out.diagnostics.len(), 3);
}

#[test]
fn unresolved_and_unknown_type_contexts_do_not_cascade() {
    // 1. Unresolved context in inject and provide: uses of the injected field stay silent,
    //    while the provide expression is still checked without an expected type.
    let src = concat!(
        "component App {\n",
        "    inject missing\n",
        "    derived d = missing + 1\n",
        "    provide missing = 1 + 2\n",
        "    provide other = bad_var\n",
        "    view {\n",
        "        Column {\n",
        "            Text(missing)\n",
        "            Text(\"{missing}\")\n",
        "            Button(\"x\", on_click: { missing() })\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    let out = analyze_source(src);
    let undef: Vec<&str> = out
        .diagnostics
        .iter()
        .map(|d| {
            assert_eq!(d.code, "name.undefined");
            slice(src, d.span)
        })
        .collect();
    assert_eq!(undef, ["missing", "missing", "other", "bad_var"]);

    // 2. Context with an unknown type: injecting, providing, and using it stay silent.
    let bad_ty = concat!(
        "context bad: NoSuchType\n",
        "component App {\n",
        "    inject bad\n",
        "    derived d = bad + 1\n",
        "    provide bad = []\n",
        "    view { Text(bad) }\n",
        "}\n",
    );
    let bad_ty_out = analyze_source(bad_ty);
    assert_eq!(codes(&bad_ty_out.diagnostics), ["type.unknown"]);
    assert_eq!(slice(bad_ty, bad_ty_out.diagnostics[0].span), "NoSuchType");
}

#[test]
fn derived_and_provide_can_read_injected_fields() {
    let src = concat!(
        "context depth: int = 0\n",
        "component Node {\n",
        "    derived next_depth: int = depth + 1\n",
        "    inject depth\n",
        "    provide depth = next_depth\n",
        "    view { Text(\"{depth} -> {next_depth}\") }\n",
        "}\n",
    );
    let out = analyze_source(src);
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let comp = &out.module.components[0];
    assert_eq!(
        comp.derived_deps.get("next_depth").map(Vec::as_slice),
        Some(&["depth".to_string()][..])
    );
    let program = out.program.expect("program");
    let node = program.component(program.runnable_component().unwrap());
    // f0 is derived `next_depth`, f1 is inject `depth`.
    assert_eq!(node.fields()[0].kind(), FieldKind::Derived);
    assert_eq!(node.fields()[1].kind(), FieldKind::Inject);
    assert_eq!(node.fields()[0].derived_deps(), &[node.fields()[1].id()]);
    assert_eq!(node.provides().len(), 1);
    assert_eq!(node.provides()[0].context(), program.contexts()[0].id());
}

#[test]
fn context_imports_enforce_visibility_missing_export_non_reexport_and_cycle_silence() {
    // 1. module.private and module.missing_export
    let vis_resolver = MemoryResolver {
        files: [
            (
                "app.wf".into(),
                concat!(
                    "import \"defs.wf\" { hidden, absent }\n",
                    "component App { view { Text(\"ok\") } }\n",
                )
                .into(),
            ),
            (
                "defs.wf".into(),
                "context hidden: string = \"secret\"\n".into(),
            ),
        ]
        .into(),
    };
    let vis_out = analyze_entry(&vis_resolver, Path::new("app.wf")).unwrap();
    assert_eq!(
        codes(&vis_out.diagnostics),
        ["module.private", "module.missing_export"]
    );
    let app_src = &vis_resolver.files[Path::new("app.wf")];
    assert_eq!(slice(app_src, vis_out.diagnostics[0].span), "hidden");
    assert_eq!(slice(app_src, vis_out.diagnostics[1].span), "absent");

    // 2. Imported context is not re-exported.
    let reexport_resolver = MemoryResolver {
        files: [
            (
                "app.wf".into(),
                concat!(
                    "import \"mid.wf\" { theme }\n",
                    "component App { view { Text(\"ok\") } }\n",
                )
                .into(),
            ),
            ("mid.wf".into(), "import \"base.wf\" { theme }\n".into()),
            (
                "base.wf".into(),
                "pub context theme: string = \"light\"\n".into(),
            ),
        ]
        .into(),
    };
    let reexport_out = analyze_entry(&reexport_resolver, Path::new("app.wf")).unwrap();
    assert_eq!(codes(&reexport_out.diagnostics), ["module.missing_export"]);

    // 3. Silent back edge of a module cycle: provide and inject naming the cycle-imported
    //    context report nothing beyond `module.cycle`.
    let cycle_resolver = MemoryResolver {
        files: [
            (
                "app.wf".into(),
                concat!(
                    "import \"b.wf\" { theme }\n",
                    "pub context app_ctx: int = 1\n",
                    "component App {\n",
                    "    inject theme\n",
                    "    provide theme = \"dark\"\n",
                    "    view { Text(theme) }\n",
                    "}\n",
                )
                .into(),
            ),
            (
                "b.wf".into(),
                concat!(
                    "import \"app.wf\" { app_ctx }\n",
                    "pub context theme: string = \"light\"\n",
                    "component B {\n",
                    "    inject app_ctx\n",
                    "    provide app_ctx = 2\n",
                    "    view { Text(\"{app_ctx}\") }\n",
                    "}\n",
                )
                .into(),
            ),
        ]
        .into(),
    };
    let cycle_out = analyze_entry(&cycle_resolver, Path::new("app.wf")).unwrap();
    assert_eq!(codes(&cycle_out.diagnostics), ["module.cycle"]);
    assert!(cycle_out.program.is_none());
}

#[test]
fn two_files_declaring_same_context_name_get_distinct_identities_and_ordered_ir() {
    let resolver = MemoryResolver {
        files: [
            (
                "app.wf".into(),
                concat!(
                    "import \"a.wf\" { ShowA }\n",
                    "import \"b.wf\" { ShowB }\n",
                    "context theme: string = \"app\"\n",
                    "context unused_app: int = 7\n",
                    "component App {\n",
                    "    inject theme\n",
                    "    view {\n",
                    "        Column {\n",
                    "            Text(theme)\n",
                    "            ShowA()\n",
                    "            ShowB()\n",
                    "        }\n",
                    "    }\n",
                    "}\n",
                )
                .into(),
            ),
            (
                "a.wf".into(),
                concat!(
                    "context theme: string = \"from-a\"\n",
                    "context extra_a: int = 1\n",
                    "pub component ShowA {\n",
                    "    inject theme\n",
                    "    view { Text(theme) }\n",
                    "}\n",
                )
                .into(),
            ),
            (
                "b.wf".into(),
                concat!(
                    "context theme: string = \"from-b\"\n",
                    "pub component ShowB {\n",
                    "    inject theme\n",
                    "    view { Text(theme) }\n",
                    "}\n",
                )
                .into(),
            ),
        ]
        .into(),
    };

    let out = analyze_entry(&resolver, Path::new("app.wf")).unwrap();
    assert!(
        out.diagnostics.is_empty(),
        "unexpected diagnostics: {}",
        codes(&out.diagnostics).join(", ")
    );
    let program = out.program.expect("program");

    // Modules compile in dependency order (`a.wf`, `b.wf`, `app.wf`), and contexts follow
    // module compilation order and declaration order within each module, unused contexts included.
    let summary: Vec<(&str, Option<&Path>, usize)> = program
        .contexts()
        .iter()
        .map(|c| (c.name(), c.file(), c.id().index()))
        .collect();
    assert_eq!(
        summary,
        [
            ("theme", Some(Path::new("a.wf")), 0),
            ("extra_a", Some(Path::new("a.wf")), 1),
            ("theme", Some(Path::new("b.wf")), 2),
            ("theme", Some(Path::new("app.wf")), 3),
            ("unused_app", Some(Path::new("app.wf")), 4),
        ]
    );

    // Each component's `inject theme` resolves to its own file's distinct `ContextId`.
    let app_ctx = program.component(program.components()[0].id()).fields()[0].context();
    let a_ctx = program.component(program.components()[1].id()).fields()[0].context();
    let b_ctx = program.component(program.components()[2].id()).fields()[0].context();
    assert_eq!(app_ctx, Some(program.contexts()[3].id()));
    assert_eq!(a_ctx, Some(program.contexts()[0].id()));
    assert_eq!(b_ctx, Some(program.contexts()[2].id()));
}
