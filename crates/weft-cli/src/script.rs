//! The script format of `weft play` (RFC 0013, section 2.4).

use std::borrow::Cow;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::str::Chars;

use weft_engine::{Key, Modifiers};
use weft_layout::Size;

use crate::args::{dimension, NodeSelector};

pub(super) const MAX_SCRIPT_BYTES: usize = 1024 * 1024;
/// Steps of a whole run, counted after repetition.
pub(super) const MAX_STEPS: u64 = 10_000;
/// Characters of a program's or a script's text that a message quotes.
const MAX_QUOTED_CHARS: usize = 200;

/// Why a run failed: the `line`, `code` and `message` of the output.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Failure {
    pub line: Option<usize>,
    pub code: &'static str,
    pub message: String,
}

impl Failure {
    pub fn new(line: Option<usize>, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            line,
            code,
            message: message.into(),
        }
    }
}

/// `text`, cut to [`MAX_QUOTED_CHARS`] characters for a message.
pub(super) fn cut(text: &str) -> Cow<'_, str> {
    match text.char_indices().nth(MAX_QUOTED_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]).into(),
        None => text.into(),
    }
}

/// A node path as the script wrote it and as indices.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Node {
    pub label: String,
    pub indices: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pointer {
    Click,
    Press,
    Release,
    Hover,
}

#[derive(Debug, PartialEq)]
pub(super) enum Step {
    Viewport(Size),
    Pointer(Pointer, Node),
    Key(Key, Modifiers),
    Type(String),
    Preedit(String),
    Commit(String),
    Wheel(Node, f32),
    ExpectText(Node, String),
    ExpectFocus(Option<Node>),
    ExpectNode { node: Node, exists: bool },
    ExpectError(String),
}

/// A step and the line, from 1, that holds it.
#[derive(Debug, PartialEq)]
pub(super) struct Line {
    pub number: usize,
    pub step: Step,
}

/// Read and parse the script at `path`, and check its limits for `repeat` runs.
pub(super) fn load(path: &Path, repeat: u64) -> Result<Vec<Line>, Failure> {
    let unreadable = |reason: String| {
        let path = path.display().to_string();
        Failure::new(
            None,
            "play.io",
            format!("failed to read `{}`: {reason}", cut(&path)),
        )
    };
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| {
            file.take(MAX_SCRIPT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|err| unreadable(err.to_string()))?;
    if bytes.len() > MAX_SCRIPT_BYTES {
        return Err(Failure::new(
            None,
            "play.limit",
            format!("the script is larger than {MAX_SCRIPT_BYTES} bytes"),
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| unreadable("it is not UTF-8".to_owned()))?;
    let lines = parse(&text)?;
    let steps = u64::try_from(lines.len())
        .ok()
        .and_then(|n| n.checked_mul(repeat));
    if steps.is_none_or(|steps| steps > MAX_STEPS) {
        return Err(Failure::new(
            None,
            "play.limit",
            format!("the script runs more than {MAX_STEPS} steps"),
        ));
    }
    Ok(lines)
}

pub(super) fn parse(text: &str) -> Result<Vec<Line>, Failure> {
    let mut lines = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let number = index + 1;
        let line = line.strip_suffix('\r').unwrap_or(line);
        let step = words(line)
            .and_then(|words| {
                if words.is_empty() {
                    Ok(None)
                } else {
                    step(words).map(Some)
                }
            })
            .map_err(|message| Failure::new(Some(number), "play.syntax", message))?;
        if let Some(step) = step {
            lines.push(Line { number, step });
        }
    }
    Ok(lines)
}

#[derive(Debug)]
enum Word {
    Bare(String),
    /// A quoted string, decoded.
    Quoted(String),
}

/// Split a line at spaces and tabs, up to a `#` outside a string.
fn words(line: &str) -> Result<Vec<Word>, String> {
    let separator = |c: char| c == ' ' || c == '\t';
    let mut words = Vec::new();
    let mut chars = line.chars();
    while let Some(first) = chars.next() {
        match first {
            '#' => break,
            c if separator(c) => {}
            '"' => {
                words.push(Word::Quoted(string(&mut chars)?));
                if chars
                    .clone()
                    .next()
                    .is_some_and(|c| !separator(c) && c != '#')
                {
                    return Err("expected a space after a string".to_owned());
                }
            }
            c => {
                let mut word = String::from(c);
                while let Some(c) = chars.clone().next() {
                    if separator(c) || c == '#' {
                        break;
                    }
                    if c == '"' {
                        return Err("expected a space before a string".to_owned());
                    }
                    word.push(c);
                    chars.next();
                }
                words.push(Word::Bare(word));
            }
        }
    }
    Ok(words)
}

/// Decode a string after its opening quote, with the escapes of `.wf` strings.
fn string(chars: &mut Chars<'_>) -> Result<String, String> {
    let mut value = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Ok(value),
            '\\' => match chars.next() {
                Some('n') => value.push('\n'),
                Some('t') => value.push('\t'),
                Some(other) => value.push(other),
                None => break,
            },
            other => value.push(other),
        }
    }
    Err("unterminated string".to_owned())
}

/// The arguments of one step.
struct Arguments(std::vec::IntoIter<Word>);

impl Arguments {
    fn bare(&mut self, what: &str) -> Result<String, String> {
        match self.0.next() {
            Some(Word::Bare(word)) => Ok(word),
            Some(Word::Quoted(_)) => Err(format!("expected {what}, not a string")),
            None => Err(format!("expected {what}")),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        match self.0.next() {
            Some(Word::Quoted(text)) => Ok(text),
            Some(Word::Bare(word)) => {
                Err(format!("expected a quoted string, not `{}`", cut(&word)))
            }
            None => Err("expected a quoted string".to_owned()),
        }
    }

    fn node(&mut self) -> Result<Node, String> {
        node(&self.bare("a node path")?)
    }

    fn dimension(&mut self) -> Result<f32, String> {
        let word = self.bare("a width and a height")?;
        dimension(&word).ok_or_else(|| {
            format!(
                "expected a positive finite dimension of at most 1000000, not `{}`",
                cut(&word)
            )
        })
    }

    fn end(mut self) -> Result<(), String> {
        match self.0.next() {
            None => Ok(()),
            Some(_) => Err("unexpected extra argument".to_owned()),
        }
    }
}

fn node(label: &str) -> Result<Node, String> {
    match NodeSelector::parse(label) {
        Some(selector) => Ok(Node {
            label: cut(label).into_owned(),
            indices: selector.indices,
        }),
        None => Err(format!(
            "expected a node path such as view[0].3.2, not `{}`",
            cut(label)
        )),
    }
}

fn key(args: &mut Arguments) -> Result<Step, String> {
    let name = args.bare("a key name")?;
    let key = match name.as_str() {
        "Tab" => Key::Tab,
        "Enter" => Key::Enter,
        "Space" => Key::Space,
        "Escape" => Key::Escape,
        "Left" => Key::ArrowLeft,
        "Right" => Key::ArrowRight,
        "Home" => Key::Home,
        "End" => Key::End,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        _ => return Err(format!("unknown key `{}`", cut(&name))),
    };
    let mut modifiers = Modifiers::default();
    while args.0.len() > 0 {
        let name = args.bare("a modifier")?;
        let held = match name.as_str() {
            "shift" => &mut modifiers.shift,
            "ctrl" => &mut modifiers.ctrl,
            "alt" => &mut modifiers.alt,
            "super" => &mut modifiers.super_key,
            _ => return Err(format!("unknown modifier `{}`", cut(&name))),
        };
        if std::mem::replace(held, true) {
            return Err(format!("repeated modifier `{name}`"));
        }
    }
    Ok(Step::Key(key, modifiers))
}

fn expect(args: &mut Arguments) -> Result<Step, String> {
    let what = args.bare("what to expect")?;
    Ok(match what.as_str() {
        "text" => Step::ExpectText(args.node()?, args.string()?),
        "focus" => {
            let target = args.bare("a node path or `none`")?;
            Step::ExpectFocus(match target.as_str() {
                "none" => None,
                path => Some(node(path)?),
            })
        }
        "node" | "no-node" => Step::ExpectNode {
            node: args.node()?,
            exists: what == "node",
        },
        "error" => Step::ExpectError(args.string()?),
        _ => return Err(format!("unknown expectation `{}`", cut(&what))),
    })
}

fn step(words: Vec<Word>) -> Result<Step, String> {
    let mut args = Arguments(words.into_iter());
    let name = args.bare("a step")?;
    let pointer = |args: &mut Arguments, kind| Ok::<_, String>(Step::Pointer(kind, args.node()?));
    let step = match name.as_str() {
        "viewport" => Step::Viewport(Size {
            width: args.dimension()?,
            height: args.dimension()?,
        }),
        "click" => pointer(&mut args, Pointer::Click)?,
        "press" => pointer(&mut args, Pointer::Press)?,
        "release" => pointer(&mut args, Pointer::Release)?,
        "hover" => pointer(&mut args, Pointer::Hover)?,
        "key" => key(&mut args)?,
        "type" => Step::Type(args.string()?),
        "preedit" => Step::Preedit(args.string()?),
        "commit" => Step::Commit(args.string()?),
        "wheel" => {
            let target = args.node()?;
            let word = args.bare("a number of lines")?;
            let lines = word
                .parse::<f32>()
                .ok()
                .filter(|lines| lines.is_finite())
                .ok_or_else(|| {
                    format!("expected a finite number of lines, not `{}`", cut(&word))
                })?;
            Step::Wheel(target, lines)
        }
        "expect" => expect(&mut args)?,
        _ => return Err(format!("unknown step `{}`", cut(&name))),
    };
    args.end()?;
    Ok(step)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::tests::UniqueTempDir;

    fn one(line: &str) -> Step {
        let mut lines = parse(line).expect("parse");
        assert_eq!(lines.len(), 1, "{line}");
        lines.remove(0).step
    }

    fn path(indices: &[usize]) -> Node {
        let mut label = format!("view[{}]", indices[0]);
        for index in &indices[1..] {
            label.push_str(&format!(".{index}"));
        }
        Node {
            label,
            indices: indices.to_vec(),
        }
    }

    #[test]
    fn every_step_kind_parses() {
        let held = |shift, ctrl, alt, super_key| Modifiers {
            shift,
            ctrl,
            alt,
            super_key,
        };
        let none = Modifiers::default();
        for (line, step) in [
            (
                "viewport 360.5 1000000",
                Step::Viewport(Size {
                    width: 360.5,
                    height: 1_000_000.0,
                }),
            ),
            (
                "click view[0].3.2",
                Step::Pointer(Pointer::Click, path(&[0, 3, 2])),
            ),
            ("press view[1]", Step::Pointer(Pointer::Press, path(&[1]))),
            (
                "release view[1]",
                Step::Pointer(Pointer::Release, path(&[1])),
            ),
            ("hover view[1]", Step::Pointer(Pointer::Hover, path(&[1]))),
            ("key Tab", Step::Key(Key::Tab, none)),
            (
                "key Enter shift",
                Step::Key(Key::Enter, held(true, false, false, false)),
            ),
            (
                "key Space super alt ctrl shift",
                Step::Key(Key::Space, held(true, true, true, true)),
            ),
            ("key Escape", Step::Key(Key::Escape, none)),
            ("key Left", Step::Key(Key::ArrowLeft, none)),
            ("key Right", Step::Key(Key::ArrowRight, none)),
            ("key Home", Step::Key(Key::Home, none)),
            ("key End", Step::Key(Key::End, none)),
            ("key Backspace", Step::Key(Key::Backspace, none)),
            ("key Delete", Step::Key(Key::Delete, none)),
            ("type \"a b\"", Step::Type("a b".into())),
            ("preedit \"\"", Step::Preedit(String::new())),
            ("commit \"好\"", Step::Commit("好".into())),
            ("wheel view[0] -2.5", Step::Wheel(path(&[0]), -2.5)),
            (
                "expect text view[0].1 \"Count: 2\"",
                Step::ExpectText(path(&[0, 1]), "Count: 2".into()),
            ),
            ("expect focus none", Step::ExpectFocus(None)),
            ("expect focus view[0]", Step::ExpectFocus(Some(path(&[0])))),
            (
                "expect node view[0]",
                Step::ExpectNode {
                    node: path(&[0]),
                    exists: true,
                },
            ),
            (
                "expect no-node view[0]",
                Step::ExpectNode {
                    node: path(&[0]),
                    exists: false,
                },
            ),
            ("expect error \"zero\"", Step::ExpectError("zero".into())),
        ] {
            assert_eq!(one(line), step, "{line}");
        }
    }

    #[test]
    fn comments_blank_lines_line_ends_and_escapes() {
        let lines = parse(
            "# comment\r\n\r\n \t \nkey Tab # trailing\r\n\ttype \"#1 {x} \\n\\t\\\"\\\\\\q\"#c\nkey End#c",
        )
        .expect("parse");
        let numbers: Vec<_> = lines.iter().map(|line| line.number).collect();
        assert_eq!(numbers, [4, 5, 6]);
        assert_eq!(lines[1].step, Step::Type("#1 {x} \n\t\"\\q".into()));
    }

    #[test]
    fn every_deviation_is_a_syntax_error_with_its_line() {
        for line in [
            "jump view[0]",
            "\"click\" view[0]",
            "click",
            "click view[0] view[1]",
            "click view[00]",
            "click \"view[0]\"",
            "viewport 10",
            "viewport 0 10",
            "viewport 10 inf",
            "viewport 1000001 1",
            "viewport 10x10",
            "key",
            "key Up",
            "key tab",
            "key Tab meta",
            "key Tab shift shift",
            "type",
            "type abc",
            "type \"abc",
            "type \"abc\\",
            "type \"abc\\\"",
            "type \"a\"b",
            "type a\"b\"",
            "type \"a\" \"b\"",
            "wheel view[0]",
            "wheel view[0] NaN",
            "wheel view[0] 1e39",
            "wheel view[0] many",
            "expect",
            "expect color view[0]",
            "expect text view[0]",
            "expect text view[0] abc",
            "expect focus",
            "expect focus nothing",
            "expect node none",
            "expect error",
            "key Tab\rkey Tab",
        ] {
            let failure = parse(&format!("# first\n{line}\n")).expect_err(line);
            assert_eq!(
                (failure.line, failure.code),
                (Some(2), "play.syntax"),
                "{line}"
            );
        }
    }

    #[test]
    fn a_long_word_is_cut_in_a_message() {
        let failure = parse(&"é".repeat(300)).expect_err("unknown step");
        assert_eq!(
            failure.message,
            format!("unknown step `{}…`", "é".repeat(200))
        );
    }

    #[test]
    fn limits_hold_at_their_bounds() {
        let dir = UniqueTempDir::new_in(&std::env::temp_dir());
        let script = dir.path.join("s.play");
        let load_text = |text: &str, repeat| {
            fs::write(&script, text).unwrap();
            load(&script, repeat).map(|lines| lines.len())
        };
        let code = |result: Result<usize, Failure>| {
            let failure = result.expect_err("over the limit");
            assert_eq!(failure.line, None);
            failure.code
        };

        let full = format!("#{}", "x".repeat(MAX_SCRIPT_BYTES - 1));
        assert_eq!(load_text(&full, 1), Ok(0));
        assert_eq!(code(load_text(&format!("{full}x"), 1)), "play.limit");

        let steps = "key Tab\n".repeat(MAX_STEPS as usize);
        assert_eq!(load_text(&steps, 1), Ok(10_000));
        assert_eq!(
            code(load_text(&format!("{steps}key Tab\n"), 1)),
            "play.limit"
        );
        assert_eq!(load_text("key Tab\nkey Tab\n", 5_000), Ok(2));
        assert_eq!(code(load_text("key Tab\nkey Tab\n", 5_001)), "play.limit");
        assert_eq!(
            code(load_text("key Tab\nkey Tab\n", u64::MAX)),
            "play.limit"
        );
        // Without a step there is nothing to repeat.
        assert_eq!(load_text("# nothing\n", u64::MAX), Ok(0));

        fs::write(&script, [b'#', 0xff]).unwrap();
        assert_eq!(load(&script, 1).expect_err("not UTF-8").code, "play.io");
        let missing = load(&dir.path.join("missing"), 1).expect_err("missing");
        assert_eq!((missing.line, missing.code), (None, "play.io"));
    }
}
