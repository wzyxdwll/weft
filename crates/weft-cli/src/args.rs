use std::ffi::OsString;
use std::path::Path;

use weft_compiler::{StyleProperty, MAX_LAYOUT_DIM};
use weft_layout::Size;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    Ast,
    Check,
    Ir,
    Run,
    Dev,
    Snapshot,
    Play,
}

/// The second file and the repetition of `play`.
pub(super) struct PlayOptions<'a> {
    pub script: &'a Path,
    pub repeat: u64,
}

pub(super) struct NodeSelector<'a> {
    pub label: &'a str,
    pub indices: Vec<usize>,
}

impl<'a> NodeSelector<'a> {
    pub(super) fn parse(label: &'a str) -> Option<Self> {
        let (root, rest) = label.strip_prefix("view[")?.split_once(']')?;
        let index = |s: &str| {
            if s.is_empty()
                || !s.bytes().all(|b| b.is_ascii_digit())
                || (s.len() > 1 && s.starts_with('0'))
            {
                return None;
            }
            s.parse::<usize>().ok()
        };
        let mut indices = vec![index(root)?];
        if !rest.is_empty() {
            for child in rest.strip_prefix('.')?.split('.') {
                if indices.len() >= weft_syntax::HARD_MAX_NESTING_DEPTH {
                    return None;
                }
                indices.push(index(child)?);
            }
        }
        Some(Self { label, indices })
    }
}

#[derive(Default)]
pub(super) struct SnapshotOptions<'a> {
    pub node: Option<NodeSelector<'a>>,
    pub property: Option<StyleProperty>,
    pub viewport: Option<Size>,
}

pub(super) struct Invocation<'a> {
    pub command: Command,
    pub path: &'a Path,
    pub json: bool,
    pub snapshot: SnapshotOptions<'a>,
    /// `--frame-stats` of `run`, `dev` and `play`.
    pub frame_stats: bool,
    /// `Some` exactly for `play`.
    pub play: Option<PlayOptions<'a>>,
}

/// One window or script dimension: finite, above 0 and within the layout limit.
pub(super) fn dimension(s: &str) -> Option<f32> {
    let n: f64 = s.parse().ok()?;
    (n as f32 > 0.0 && n <= MAX_LAYOUT_DIM).then_some(n as f32)
}

fn viewport(s: &str) -> Option<Size> {
    let (w, h) = s.split_once('x')?;
    Some(Size {
        width: dimension(w)?,
        height: dimension(h)?,
    })
}

pub(super) fn parse(args: &[OsString]) -> Result<Invocation<'_>, String> {
    let [_, name, tail @ ..] = args else {
        return Err("expected a command and file".into());
    };
    let command = match name.to_str() {
        Some("ast") => Command::Ast,
        Some("check") => Command::Check,
        Some("ir") => Command::Ir,
        Some("run") => Command::Run,
        Some("dev") => Command::Dev,
        Some("snapshot") => Command::Snapshot,
        Some("play") => Command::Play,
        _ => return Err(format!("unknown command `{}`", name.to_string_lossy())),
    };
    let mut path = None;
    let mut snapshot = SnapshotOptions::default();
    let mut format = None;
    let mut frame_stats = false;
    let mut positional = false;
    let mut script = None;
    let mut repeat = None;
    let mut args = tail.iter();
    while let Some(arg) = args.next() {
        if !positional && arg == "--" {
            positional = true;
            continue;
        }
        if let Some(option) = arg.to_str().filter(|s| !positional && s.starts_with("--")) {
            let (key, inline) = option
                .split_once('=')
                .map_or((option, None), |(k, v)| (k, Some(v)));
            let mut value = || {
                inline
                    .or_else(|| args.next().and_then(|v| v.to_str()))
                    .ok_or_else(|| format!("expected a UTF-8 value for {key}"))
            };
            match (command, key) {
                (Command::Run | Command::Dev | Command::Play, "--frame-stats")
                    if !frame_stats && inline.is_none() =>
                {
                    frame_stats = true;
                }
                (Command::Play, "--repeat") if repeat.is_none() => {
                    repeat = Some(
                        value()?
                            .parse::<u64>()
                            .ok()
                            .filter(|&n| n >= 1)
                            .ok_or("expected a repeat count of at least 1")?,
                    );
                }
                (Command::Check | Command::Snapshot, "--format") if format.is_none() => {
                    let value = value()?;
                    if !(value == "json" || (value == "text" && command == Command::Check)) {
                        return Err(format!("unsupported output format {value:?}"));
                    }
                    format = Some(value);
                }
                (Command::Snapshot, "--node") if snapshot.node.is_none() => {
                    snapshot.node = Some(
                        NodeSelector::parse(value()?)
                            .ok_or("expected a node path such as view[0].3.2")?,
                    );
                }
                (Command::Snapshot, "--explain") if snapshot.property.is_none() => {
                    snapshot.property = Some(StyleProperty::parse(value()?).ok_or(
                        "expected a resolved style property such as bg, padding_x or weight",
                    )?);
                }
                (Command::Snapshot, "--viewport") if snapshot.viewport.is_none() => {
                    snapshot.viewport = Some(viewport(value()?).ok_or("expected a positive finite WIDTHxHEIGHT viewport (maximum 1000000 per axis)")?);
                }
                _ => {
                    return Err(format!(
                        "unknown or repeated option {key:?} for {}",
                        name.to_string_lossy()
                    ))
                }
            }
        } else if path.is_none() {
            path = Some(Path::new(arg));
        } else if command != Command::Play {
            return Err("too many arguments (expected one .wf file)".into());
        } else if script.replace(Path::new(arg)).is_some() {
            return Err("too many arguments (expected one .wf file and one script)".into());
        }
    }
    if snapshot.property.is_some() && snapshot.node.is_none() {
        return Err("--explain requires --node".into());
    }
    let path = path.ok_or("expected a .wf file")?;
    let play = if command == Command::Play {
        Some(PlayOptions {
            script: script.ok_or("expected a script file")?,
            repeat: repeat.unwrap_or(1),
        })
    } else {
        None
    };
    Ok(Invocation {
        command,
        path,
        json: matches!(command, Command::Snapshot | Command::Play) || format == Some("json"),
        snapshot,
        frame_stats,
        play,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_stats_belongs_to_run_and_dev_once_and_without_a_value() {
        let parsed = |command: &str| {
            let args: Vec<_> = command.split(' ').map(OsString::from).collect();
            parse(&args).map(|invocation| invocation.frame_stats)
        };
        for command in [
            "weft run --frame-stats app.wf",
            "weft run app.wf --frame-stats",
            "weft dev app.wf --frame-stats",
        ] {
            assert_eq!(parsed(command), Ok(true), "{command}");
        }
        assert_eq!(parsed("weft run app.wf"), Ok(false));
        for command in [
            "weft run --frame-stats --frame-stats app.wf",
            "weft run --frame-stats=x app.wf",
            "weft dev --frame-stats= app.wf",
            "weft check --frame-stats app.wf",
            "weft ast --frame-stats app.wf",
            "weft ir --frame-stats app.wf",
            "weft snapshot --frame-stats app.wf",
        ] {
            assert!(parsed(command).is_err(), "{command}");
        }
    }

    #[test]
    fn play_takes_two_files_and_each_option_once() {
        let parsed = |command: &str| {
            let args: Vec<_> = command.split(' ').map(OsString::from).collect();
            parse(&args).map(|invocation| {
                let play = invocation.play.expect("play options");
                (
                    invocation.path.to_owned(),
                    play.script.to_owned(),
                    play.repeat,
                    invocation.frame_stats,
                )
            })
        };
        let files = |repeat, stats| Ok(("a.wf".into(), "s".into(), repeat, stats));
        assert_eq!(parsed("weft play a.wf s"), files(1, false));
        assert_eq!(
            parsed("weft play --repeat 3 a.wf --frame-stats s"),
            files(3, true)
        );
        assert_eq!(parsed("weft play a.wf s --repeat=2"), files(2, false));
        assert_eq!(parsed("weft play -- a.wf s"), files(1, false));
        for command in [
            "weft play",
            "weft play a.wf",
            "weft play a.wf s t",
            "weft play a.wf s --repeat",
            "weft play a.wf s --repeat 0",
            "weft play a.wf s --repeat -1",
            "weft play a.wf s --repeat 1.5",
            "weft play a.wf s --repeat 1 --repeat 1",
            "weft play a.wf s --frame-stats --frame-stats",
            "weft play a.wf s --format json",
            "weft play a.wf s --viewport 3x4",
            "weft run a.wf --repeat 2",
        ] {
            assert!(parsed(command).is_err(), "{command}");
        }
    }

    #[test]
    fn selectors_and_viewports_fail_before_io_and_options_accept_both_positions() {
        for text in [
            "view[-1]",
            "view[]",
            "view[00]",
            "view[0].",
            "view[0]1",
            "view[0].+1",
            "view[0].９",
        ] {
            assert!(NodeSelector::parse(text).is_none(), "{text}");
        }
        assert!(NodeSelector::parse(&format!("view[0]{}", ".0".repeat(256))).is_none());
        for text in [
            "NaNx4",
            "8xinf",
            "1e-99x2",
            "1x0",
            "-1x2",
            "1000001x1",
            "1x2x3",
        ] {
            assert!(viewport(text).is_none(), "{text}");
        }
        for command in [
            "weft snapshot --explain bg missing.wf",
            "weft check --format",
            "weft check --format json --format=json app.wf",
            "weft run --format=json app.wf",
            "weft snapshot --node view[0] --explain unknown app.wf",
            "weft snapshot app.wf --viewport 3x4 --viewport 4x5",
        ] {
            let args: Vec<_> = command.split(' ').map(OsString::from).collect();
            assert!(parse(&args).is_err(), "{command}");
        }
        for command in [
            "weft check --format json app.wf",
            "weft check app.wf --format=json",
        ] {
            let args: Vec<_> = command.split(' ').map(OsString::from).collect();
            assert!(parse(&args).unwrap().json);
        }
        let args = [
            "weft".into(),
            "snapshot".into(),
            "--".into(),
            "--example.wf".into(),
        ];
        assert_eq!(parse(&args).unwrap().path, Path::new("--example.wf"));
    }
}
