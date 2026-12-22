use std::collections::BTreeMap;
use std::fmt::{self, Display};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use weft_host::{FrameStage, FrameStats};
use weft_syntax::{Diagnostic, Span};

pub(super) const SCHEMA_VERSION: u8 = 1;

/// JSON string literal. Copy ordinary UTF-8 in runs and escape each required scalar once.
pub(super) struct Quoted<'a>(pub &'a str);

impl Display for Quoted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("\"")?;
        let mut from = 0;
        for (i, ch) in self.0.char_indices() {
            let escape = match ch {
                '"' => "\\\"",
                '\\' => "\\\\",
                '\n' => "\\n",
                '\r' => "\\r",
                '\t' => "\\t",
                '\0'..='\x1f' => "",
                _ => continue,
            };
            f.write_str(&self.0[from..i])?;
            if escape.is_empty() {
                write!(f, "\\u{:04x}", u32::from(ch))?;
            } else {
                f.write_str(escape)?;
            }
            from = i + ch.len_utf8();
        }
        f.write_str(&self.0[from..])?;
        f.write_str("\"")
    }
}

pub(super) fn path_text(path: &Path) -> std::borrow::Cow<'_, str> {
    let text = path.to_string_lossy();
    if std::path::MAIN_SEPARATOR != '/' && text.contains(std::path::MAIN_SEPARATOR) {
        text.replace(std::path::MAIN_SEPARATOR, "/").into()
    } else {
        text
    }
}

pub(super) fn span_json(span: Span) -> String {
    format!(r#"{{"start":{},"end":{}}}"#, span.start, span.end)
}

/// The frame statistics of a window run, on one line (RFC 0013 `--frame-stats`).
pub(super) fn frame_stats(out: &mut impl Write, stats: &FrameStats) -> io::Result<()> {
    write!(
        out,
        r#"{{"schema_version":{SCHEMA_VERSION},"kind":"frame_stats","#
    )?;
    frame_stats_fields(out, "window", stats)?;
    out.write_all(b"}\n")
}

/// The keys from `source` to `total`, without the surrounding braces.
pub(super) fn frame_stats_fields(
    out: &mut impl Write,
    source: &str,
    stats: &FrameStats,
) -> io::Result<()> {
    const STAGES: [(FrameStage, &str); 8] = [
        (FrameStage::Prepare, "prepare"),
        (FrameStage::Layout, "layout"),
        (FrameStage::Measure, "measure"),
        (FrameStage::Paint, "paint"),
        (FrameStage::Acquire, "acquire"),
        (FrameStage::Encode, "encode"),
        (FrameStage::Submit, "submit"),
        (FrameStage::Present, "present"),
    ];
    write!(
        out,
        r#""source":{},"frames":{},"window":{},"unit":"us","stages":{{"#,
        Quoted(source),
        stats.frames(),
        stats.window()
    )?;
    let mut separator = "";
    for (stage, name) in STAGES {
        let numbers = summary(|p| stats.percentile(stage, p), || stats.max(stage));
        if let Some(numbers) = numbers {
            write!(out, "{separator}{}:{numbers}", Quoted(name))?;
            separator = ",";
        }
    }
    let total = summary(|p| stats.total_percentile(p), || stats.total_max());
    write!(out, r#"}},"total":{}"#, total.as_deref().unwrap_or("null"))
}

/// Percentiles and maximum in whole microseconds, or `None` without a value.
fn summary(
    percentile: impl Fn(u8) -> Option<Duration>,
    max: impl Fn() -> Option<Duration>,
) -> Option<String> {
    Some(format!(
        r#"{{"p50":{},"p95":{},"p99":{},"max":{}}}"#,
        percentile(50)?.as_micros(),
        percentile(95)?.as_micros(),
        percentile(99)?.as_micros(),
        max()?.as_micros()
    ))
}

#[derive(Clone, Copy)]
struct Issue<'a> {
    code: &'static str,
    file: &'a Path,
    span: Option<Span>,
    message: &'a str,
}

pub(super) fn diagnostics(
    out: &mut impl Write,
    diagnostics: &[Diagnostic],
    entry: &Path,
) -> io::Result<()> {
    report(
        out,
        diagnostics.iter().map(|d| Issue {
            code: d.code,
            file: d.file.as_deref().unwrap_or(entry),
            span: Some(d.span),
            message: &d.message,
        }),
    )
}

pub(super) fn error(
    out: &mut impl Write,
    code: &'static str,
    file: &Path,
    message: &str,
) -> io::Result<()> {
    report(
        out,
        std::iter::once(Issue {
            code,
            file,
            span: None,
            message,
        }),
    )
}

fn report<'a>(
    out: &mut impl Write,
    issues: impl Iterator<Item = Issue<'a>> + Clone,
) -> io::Result<()> {
    let mut files = Vec::new();
    let mut ids = BTreeMap::new();
    let mut groups = Vec::new();
    // The compiler shares one Arc<Path> among a module's diagnostics. Compare that
    // identity within each run so a long path is inspected only when the owner changes.
    let mut owners = issues.clone().peekable();
    while let Some(issue) = owners.next() {
        let id = *ids.entry(issue.file).or_insert_with(|| {
            files.push(issue.file);
            files.len() - 1
        });
        let mut count = 1;
        while owners
            .next_if(|next| std::ptr::eq(next.file, issue.file))
            .is_some()
        {
            count += 1;
        }
        groups.push(std::iter::repeat_n(id, count));
    }
    write!(
        out,
        r#"{{"schema_version":{SCHEMA_VERSION},"ok":{},"files":["#,
        files.is_empty()
    )?;
    for (i, file) in files.iter().enumerate() {
        if i != 0 {
            out.write_all(b",")?;
        }
        write!(out, "{}", Quoted(&path_text(file)))?;
    }
    out.write_all(br#"],"diagnostics":["#)?;
    for (i, (issue, file_id)) in issues.zip(groups.into_iter().flatten()).enumerate() {
        if i != 0 {
            out.write_all(b",")?;
        }
        write!(
            out,
            r#"{{"code":{},"severity":"error","file":{},"span":{},"message":{}}}"#,
            Quoted(issue.code),
            file_id,
            issue.span.map_or_else(|| "null".into(), span_json),
            Quoted(issue.message)
        )?;
    }
    out.write_all(b"]}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn json_quotes_preserve_unicode_and_escape_all_control_bytes() {
        assert_eq!(Quoted("\"\\\n\r\t中😀").to_string(), r#""\"\\\n\r\t中😀""#);
        for n in 0..32u8 {
            let c = char::from(n);
            let quoted = Quoted(&c.to_string()).to_string();
            let expected = match c {
                '\n' => r#""\n""#.into(),
                '\t' => r#""\t""#.into(),
                '\r' => r#""\r""#.into(),
                _ => format!("\"\\u{n:04x}\""),
            };
            assert_eq!(quoted, expected);
        }
    }

    #[test]
    fn each_owner_is_written_once_and_failure_spans_remain_file_local() {
        let long = format!("{}.wf", "模块".repeat(1024));
        let owner: Arc<Path> = Path::new(&long).into();
        let errors: Vec<_> = (0..50)
            .map(|i| {
                let mut issue =
                    Diagnostic::coded("type.mismatch", "line\nbreak", Span::new(i, i + 1));
                issue.file = Some(owner.clone());
                issue
            })
            .collect();
        let mut output = Vec::new();
        diagnostics(&mut output, &errors, Path::new("app.wf")).unwrap();
        let json = String::from_utf8(output).unwrap();
        assert_eq!(json.lines().count(), 1);
        assert_eq!(json.matches(&long).count(), 1);
        assert_eq!(json.matches(r#""file":0"#).count(), 50);
        assert!(json.contains(r#""span":{"start":49,"end":50},"message":"line\nbreak""#));
    }

    #[test]
    fn file_ids_remain_stable_when_diagnostics_revisit_a_module() {
        let mut errors = Vec::new();
        for path in ["sub/a.wf", "app.wf", "sub/a.wf"] {
            let mut d = Diagnostic::new("expected a name", Span::new(0, 0));
            d.file = Some(Arc::from(Path::new(path)));
            errors.push(d);
        }
        let mut out = Vec::new();
        diagnostics(&mut out, &errors, Path::new("app.wf")).unwrap();
        let report = String::from_utf8(out).unwrap();
        assert!(report.contains(r#""files":["sub/a.wf","app.wf"]"#));
        let ids: Vec<_> = report
            .split(r#""file":"#)
            .skip(1)
            .map(|s| &s[..1])
            .collect();
        assert_eq!(ids, ["0", "1", "0"]);
    }
}
