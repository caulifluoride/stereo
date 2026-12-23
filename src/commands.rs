//! Commands of the user's own on the selected songs, from the right-click menu: a program to
//! run (`audacity <filename>`) or a page to open (`https://example.org/?q=<artist> <title>`).
//! Tags go in by pattern. Programs are started directly, never through a shell, so nothing in
//! a tag can be taken for part of the command.

use serde::{Deserialize, Serialize};

use crate::library::Track;
use crate::pattern::Pattern;
use crate::tags::Ctx;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Command {
    pub name: String,
    pub line: String,
}

#[derive(Debug, PartialEq)]
pub enum Run {
    Open(String),
    Program(Vec<String>),
}

/// The most songs a command runs on at once, as it runs once for each.
pub const MOST: usize = 20;

/// The command to start with: something to look a song up with.
pub fn first() -> Vec<Command> {
    vec![Command { name: "Search the Web".into(), line: "https://duckduckgo.com/?q=<artist> <title>".into() }]
}

/// The words of a line, split at spaces outside quotes and tags.
fn words(line: &str) -> Result<Vec<String>, String> {
    let (mut out, mut word, mut quote, mut depth) = (Vec::new(), None::<String>, None, 0usize);
    for c in line.chars() {
        match c {
            '"' | '\'' if quote == Some(c) => quote = None,
            '"' | '\'' if quote.is_none() && depth == 0 => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            c if c.is_whitespace() && quote.is_none() && depth == 0 => out.extend(word.take()),
            c => {
                match c {
                    '<' => depth += 1,
                    '>' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                word.get_or_insert_default().push(c);
            }
        }
    }
    if quote.is_some() {
        return Err("a quote isn't closed".into());
    }
    out.extend(word);
    Ok(out)
}

/// Text as part of a link's query.
fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

/// What `line` does for song `t`.
pub fn fill(line: &str, t: &Track, cx: &Ctx) -> Result<Run, String> {
    let line = line.trim();
    if line.starts_with("https://") || line.starts_with("http://") {
        // Only what the tags bring is encoded; the link's own text is as it was written.
        let mut out = String::new();
        let mut rest = line;
        while let Some(open) = rest.find('<') {
            let mut depth = 0;
            let close = rest[open..].char_indices().find(|(_, c)| {
                depth += i32::from(*c == '<') - i32::from(*c == '>');
                depth == 0
            });
            let (len, _) = close.ok_or("a “<” has no “>”")?;
            out.push_str(&rest[..open].replace(' ', "%20"));
            out.push_str(&encode(&Pattern::new(&rest[open..=open + len])?.show(t, cx)));
            rest = &rest[open + len + 1..];
        }
        out.push_str(&rest.replace(' ', "%20"));
        return Ok(Run::Open(out));
    }
    let args = words(line)?.iter().map(|w| Pattern::new(w).map(|p| p.show(t, cx))).collect::<Result<Vec<_>, _>>()?;
    if args.first().is_none_or(String::is_empty) {
        return Err("there's no program to run".into());
    }
    Ok(Run::Program(args))
}

/// Starts a program and leaves it running.
pub fn start(args: &[String]) -> Result<(), String> {
    let mut child = std::process::Command::new(&args[0])
        .args(&args[1..])
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("couldn't run {}: {e}", args[0]))?;
    // Waited for on a thread of its own, or it would be left a zombie when it ends.
    std::thread::Builder::new().name("stereo-command".into()).spawn(move || child.wait()).map(drop).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;

    fn run(line: &str) -> Result<Run, String> {
        let mut lib = Library::default();
        lib.add(Track { path: "/m/a b.mp3".into(), title: "$(rm -rf ~); \"x\" & y".into(), artist: "Sigur Rós".into(), ..Track::default() });
        fill(line, &lib.tracks[0], &Ctx::new(&lib))
    }

    #[test]
    fn a_tag_is_one_argument_whatever_is_in_it() {
        let want = |a: &[&str]| Ok(Run::Program(a.iter().map(|s| s.to_string()).collect()));
        assert_eq!(run("edit <filename>"), want(&["edit", "/m/a b.mp3"]));
        assert_eq!(run("tell '--by=<artist>' \"two words\" <title>"), want(&["tell", "--by=Sigur Rós", "two words", "$(rm -rf ~); \"x\" & y"]));
        assert_eq!(run("say <album|has album|no album>"), want(&["say", "no album"]));
    }

    #[test]
    fn links_have_their_tags_encoded() {
        assert_eq!(run("https://x.org/?q=<artist> <title>&n=1"), Ok(Run::Open("https://x.org/?q=Sigur%20R%C3%B3s%20%24%28rm%20-rf%20~%29%3B%20%22x%22%20%26%20y&n=1".into())));
    }

    #[test]
    fn mistakes_are_told() {
        for l in ["", "say 'x", "say <nonsense>", "https://x.org/<artist", "<album>"] {
            assert!(run(l).is_err(), "{l}");
        }
    }
}
