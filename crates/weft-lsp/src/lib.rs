use std::sync::Arc;
use weft_compiler::{analyze_source, ValueType, BUILTIN_ELEMENTS};
use weft_syntax::Diagnostic;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub detail: String,
    /// Shared owning component name for component field completions (`None` for builtins),
    /// avoiding `O(K * L)` per-field string duplication when a component has a long name.
    pub component_name: Option<Arc<str>>,
}

#[derive(Debug, Clone)]
pub struct AnalysisResult {
    pub diagnostics: Vec<Diagnostic>,
    pub completions: Vec<CompletionItem>,
}

/// Core language-server analysis host.
/// Delegates syntax + semantic validation to `weft-compiler::analyze_source`.
#[derive(Default)]
pub struct AnalysisHost;

impl AnalysisHost {
    pub fn new() -> Self {
        Self
    }

    /// Analyze a `.wf` document, returning diagnostics and completion items.
    pub fn analyze(&self, src: &str) -> AnalysisResult {
        let analysis = analyze_source(src);

        let mut completions: Vec<CompletionItem> = BUILTIN_ELEMENTS
            .iter()
            .map(|spec| CompletionItem {
                label: spec.name.to_string(),
                detail: "builtin element".to_string(),
                component_name: None,
            })
            .collect();

        for comp in &analysis.module.components {
            let shared_comp_name: Arc<str> = Arc::from(comp.name.as_str());
            for (field, info) in &comp.reactive_fields {
                let ty_label = info.ty.map(ValueType::label).unwrap_or("unknown");
                completions.push(CompletionItem {
                    label: field.clone(),
                    detail: format!("{:?}: {}", info.kind, ty_label),
                    component_name: Some(Arc::clone(&shared_comp_name)),
                });
            }
        }

        AnalysisResult {
            diagnostics: analysis.diagnostics,
            completions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provides_supported_builtin_and_component_field_completions() {
        let host = AnalysisHost::new();
        let res = host.analyze(
            r#"
            component Demo {
                state count: int = 0
                view {
                    Text("{count}")
                }
            }
            "#,
        );
        assert!(
            res.diagnostics.is_empty(),
            "diagnostics: {:?}",
            res.diagnostics
        );
        for spec in BUILTIN_ELEMENTS {
            assert!(
                res.completions.iter().any(|c| c.label == spec.name),
                "missing completion for builtin element {}",
                spec.name
            );
        }
        assert!(res.completions.iter().any(|c| {
            c.label == "count"
                && c.detail == "State: int"
                && c.component_name.as_deref() == Some("Demo")
        }));
        assert!(!res.completions.iter().any(|c| c.label == "TextInput"));
    }

    #[test]
    fn reports_unknown_type_for_unresolved_fields_instead_of_fabricating_int() {
        let host = AnalysisHost::new();
        let res = host.analyze(
            r#"
            component Broken {
                derived bad = missing
                view {
                    Text("hi")
                }
            }
            "#,
        );
        assert!(res
            .diagnostics
            .iter()
            .any(|d| d.message.contains("undefined identifier `missing`")));
        let bad = res
            .completions
            .iter()
            .find(|c| c.label == "bad")
            .expect("completion for `bad`");
        assert_eq!(bad.detail, "Derived: unknown");
        assert_eq!(bad.component_name.as_deref(), Some("Broken"));
    }

    #[test]
    fn long_component_name_is_not_duplicated_per_completion_or_diagnostic() {
        let host = AnalysisHost::new();

        let measure = |name_len: usize, field_count: usize, duplicate: bool| {
            let comp_name = "C".repeat(name_len);
            let mut src = format!("component {comp_name} {{\n");
            for i in 0..field_count {
                if duplicate {
                    src.push_str("    state dup: int = 0\n");
                } else {
                    src.push_str(&format!("    state f{i}: int = {i}\n"));
                }
            }
            src.push_str("    view { Text(\"ok\") }\n}\n");
            let res = host.analyze(&src);
            (comp_name, res)
        };

        // 1. Legal fields: completions keep full label & shared Arc<str> component_name,
        //    and detail bytes stay independent of component name length L.
        let (long_name, res_short_name) = measure(16, 40, false);
        let _ = long_name;
        let (long_name, res_long_name) = measure(4096, 40, false);
        assert!(res_long_name.diagnostics.is_empty());
        let field_items: Vec<&CompletionItem> = res_long_name
            .completions
            .iter()
            .filter(|c| c.component_name.is_some())
            .collect();
        assert_eq!(field_items.len(), 40);
        let first_arc = field_items[0].component_name.as_ref().unwrap();
        assert_eq!(first_arc.as_ref(), long_name.as_str());
        for (idx, item) in field_items.iter().enumerate() {
            assert!(
                Arc::ptr_eq(first_arc, item.component_name.as_ref().unwrap()),
                "field {idx} must share the same Arc<str> component_name"
            );
        }
        let short_detail_bytes: usize = res_short_name
            .completions
            .iter()
            .map(|c| c.label.len() + c.detail.len())
            .sum();
        let long_detail_bytes: usize = res_long_name
            .completions
            .iter()
            .map(|c| c.label.len() + c.detail.len())
            .sum();
        assert_eq!(
            long_detail_bytes, short_detail_bytes,
            "completion detail bytes must not scale with component name length"
        );

        // 2. Duplicate fields: diagnostics preserve every individual span without copying
        //    the K * L component name into each message.
        let (_, dup_short) = measure(16, 40, true);
        let (_, dup_long) = measure(4096, 40, true);
        assert_eq!(dup_short.diagnostics.len(), 39);
        assert_eq!(dup_long.diagnostics.len(), 39);
        for d in &dup_long.diagnostics {
            assert!(d.span.start < d.span.end);
            assert!(d.message.contains("duplicate field `dup`"));
        }
        let dup_short_bytes: usize = dup_short.diagnostics.iter().map(|d| d.message.len()).sum();
        let dup_long_bytes: usize = dup_long.diagnostics.iter().map(|d| d.message.len()).sum();
        assert_eq!(
            dup_long_bytes, dup_short_bytes,
            "duplicate-field diagnostic bytes must not scale with component name length"
        );
    }

    #[test]
    fn long_unknown_tag_is_reported_once_across_argument_diagnostics() {
        let host = AnalysisHost::new();

        let make_src = |tag_len: usize| {
            let tag = "U".repeat(tag_len);
            let mut args = Vec::new();
            for i in 0..18 {
                args.push(format!("u{i}: m{i}"));
            }
            for i in 0..18 {
                args.push(format!("u0: d{i}"));
            }
            args.push("gap: \"bad\"".to_string());
            args.push("gap: missing_gap".to_string());
            args.push("align: bad_align".to_string());
            args.push("align: center".to_string());
            let src = format!(
                "component UnknownTag {{\n    view {{ {tag}({}) }}\n}}\n",
                args.join(", ")
            );
            (tag, src)
        };

        let short_len = 16usize;
        let long_len = 4096usize;
        let delta = long_len - short_len;
        let (short_tag, short_src) = make_src(short_len);
        let (long_tag, long_src) = make_src(long_len);

        let comp_short = analyze_source(&short_src);
        let comp_long = analyze_source(&long_src);
        let lsp_short = host.analyze(&short_src);
        let lsp_long = host.analyze(&long_src);

        // Compiler and LSP must expose the exact same diagnostics and spans.
        assert_eq!(comp_short.diagnostics, lsp_short.diagnostics);
        assert_eq!(comp_long.diagnostics, lsp_long.diagnostics);

        for (label, short_diags, long_diags) in [
            ("compiler", &comp_short.diagnostics, &comp_long.diagnostics),
            ("lsp", &lsp_short.diagnostics, &lsp_long.diagnostics),
        ] {
            assert_eq!(
                long_diags.len(),
                short_diags.len(),
                "{label}: diagnostic count must stay constant as tag length grows"
            );

            // Unknown tag name appears in EXACTLY ONE diagnostic (the element-level unknown tag error).
            let short_tag_hits = short_diags
                .iter()
                .filter(|d| d.message.contains(&short_tag))
                .count();
            let long_tag_hits = long_diags
                .iter()
                .filter(|d| d.message.contains(&long_tag))
                .count();
            assert_eq!(short_tag_hits, 1, "{label}: short tag must appear once");
            assert_eq!(long_tag_hits, 1, "{label}: long tag must appear once");
            assert!(
                long_diags[0]
                    .message
                    .contains(&format!("unknown or unsupported element `{long_tag}`")),
                "{label}: first diagnostic must report unknown element"
            );

            // Every argument diagnostic keeps its own non-empty span shifted by `delta`,
            // while independent argument/value diagnostics are all preserved.
            for (idx, (ds, dl)) in short_diags.iter().zip(long_diags.iter()).enumerate() {
                assert!(
                    dl.span.start < dl.span.end,
                    "{label}: diag {idx} has empty span"
                );
                if idx == 0 {
                    assert_eq!(dl.span.start, ds.span.start);
                    assert_eq!(dl.span.end, ds.span.end + delta);
                } else {
                    assert_eq!(
                        dl.message, ds.message,
                        "{label}: arg diag {idx} must not include tag"
                    );
                    assert_eq!(dl.span.start, ds.span.start + delta);
                    assert_eq!(dl.span.end, ds.span.end + delta);
                }
            }

            let msgs: Vec<&str> = long_diags.iter().map(|d| d.message.as_str()).collect();
            for i in 0..18 {
                assert!(msgs
                    .iter()
                    .any(|m| *m == format!("unknown argument `u{i}`")));
                assert!(msgs
                    .iter()
                    .any(|m| *m == format!("undefined identifier `m{i}`")));
                assert!(msgs
                    .iter()
                    .any(|m| *m == format!("undefined identifier `d{i}`")));
            }
            assert_eq!(
                msgs.iter()
                    .filter(|m| **m == "duplicate argument `u0`")
                    .count(),
                18
            );
            assert!(msgs.contains(&"duplicate argument `gap`"));
            assert!(msgs.contains(&"duplicate argument `align`"));
            assert!(msgs
                .iter()
                .any(|m| m.contains("argument `gap` expects a number")));
            assert!(msgs.contains(&"undefined identifier `missing_gap`"));
            assert!(msgs
                .iter()
                .any(|m| m.contains("invalid value `bad_align` for `align`")));

            let short_bytes: usize = short_diags.iter().map(|d| d.message.len()).sum();
            let long_bytes: usize = long_diags.iter().map(|d| d.message.len()).sum();
            assert_eq!(
                long_bytes - short_bytes,
                delta,
                "{label}: increasing unknown tag length by {delta} must add exactly 1x tag bytes"
            );
        }
    }
}
