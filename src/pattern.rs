//! Patterns that spell out a song from its tags, for file names, columns, exports and the
//! command line, as Quod Libet writes them:
//!
//! - `<artist> - <title>` puts tags in; `<title~album>` joins those there are with " - ".
//! - `<tracknumber|<tracknumber>. >` puts text in only if the song has the tag, and
//!   `<album|<album>|No Album>` something else if it hasn't. The test can be a search, with
//!   its `|`, `<` and `>` written `\|`, `\<` and `\>`: `<genre=classical|<composer>|<artist>>`.
//! - `<<albumartist>||<artist>>` is the first that isn't empty.
//!
//! The other way round, [`FromPath`] reads tags out of a file's path.

use std::path::Path;

use regex::Regex;

use crate::library::{TagEdit, Track};
use crate::query::{self, Node};
use crate::tags::{Ctx, NumTag, Tag, trim_number};

#[derive(Debug, Clone)]
enum Part {
    Text(String),
    /// One tag, or several joined with " - ".
    Tags(Vec<Field>),
    If(Test, Vec<Part>, Vec<Part>),
    First(Vec<Vec<Part>>),
}

#[derive(Debug, Clone, Copy)]
enum Field {
    Tag(Tag),
    /// `<~#plays>`: the bare number.
    Number(NumTag),
}

#[derive(Debug, Clone)]
enum Test {
    Has(Vec<Field>),
    Query(Box<Node>),
}

#[derive(Debug, Clone)]
pub struct Pattern(Vec<Part>);

const DEEPEST: usize = 50;

impl Pattern {
    pub fn new(s: &str) -> Result<Pattern, String> {
        parse(&s.chars().collect::<Vec<_>>(), 0).map(Pattern)
    }

    pub fn show(&self, t: &Track, cx: &Ctx) -> String {
        let mut out = String::new();
        render(&self.0, t, cx, false, &mut out);
        out
    }

    /// The pattern filled in for a file name: a `/` in a tag's value doesn't start a folder.
    pub fn path(&self, t: &Track, cx: &Ctx) -> String {
        let mut out = String::new();
        render(&self.0, t, cx, true, &mut out);
        out
    }
}

/// Splits `s` at each `|` (or `||`, when `double`) outside brackets.
fn split(s: &[char], double: bool) -> Vec<&[char]> {
    let (mut out, mut from, mut depth, mut i) = (Vec::new(), 0, 0usize, 0);
    while i < s.len() {
        match s[i] {
            '\\' => i += 1,
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            '|' if depth == 0 && (!double || s.get(i + 1) == Some(&'|')) => {
                out.push(&s[from..i]);
                i += usize::from(double);
                from = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[from.min(s.len())..]);
    out
}

fn parse(s: &[char], depth: usize) -> Result<Vec<Part>, String> {
    if depth > DEEPEST {
        return Err("the pattern is nested too deeply".into());
    }
    let mut out = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            '\\' if i + 1 < s.len() => {
                text.push(s[i + 1]);
                i += 2;
            }
            '<' => {
                let (from, mut open) = (i + 1, 1);
                i += 1;
                while i < s.len() {
                    match s[i] {
                        '\\' => i += 1,
                        '<' => open += 1,
                        '>' => open -= 1,
                        _ => {}
                    }
                    if open == 0 {
                        break;
                    }
                    i += 1;
                }
                if open != 0 {
                    return Err("a “<” has no “>”".into());
                }
                if !text.is_empty() {
                    out.push(Part::Text(std::mem::take(&mut text)));
                }
                out.push(tag(&s[from..i], depth)?);
                i += 1;
            }
            '>' => return Err("a “>” has no “<”".into()),
            c => {
                text.push(c);
                i += 1;
            }
        }
    }
    if !text.is_empty() {
        out.push(Part::Text(text));
    }
    Ok(out)
}

/// What's between `<` and its `>`.
fn tag(s: &[char], depth: usize) -> Result<Part, String> {
    let firsts = split(s, true);
    if firsts.len() > 1 {
        return firsts.into_iter().map(|p| parse(p, depth + 1)).collect::<Result<_, _>>().map(Part::First);
    }
    let parts = split(s, false);
    let test: String = parts[0].iter().collect();
    match parts[..] {
        [_] => Ok(Part::Tags(fields(&test)?)),
        [_, then] => Ok(Part::If(self::test(&test)?, parse(then, depth + 1)?, Vec::new())),
        [_, then, other] => Ok(Part::If(self::test(&test)?, parse(then, depth + 1)?, parse(other, depth + 1)?)),
        _ => Err(format!("“{test}” has too many choices")),
    }
}

fn test(s: &str) -> Result<Test, String> {
    if !s.contains('=') && !s.trim_start().starts_with(['#', '@', '!', '&']) {
        return fields(s).map(Test::Has);
    }
    // Only the pattern's own escapes come off; the rest are the search's.
    let q = s.replace("\\|", "|").replace("\\<", "<").replace("\\>", ">");
    query::parse(&q).map(|n| Test::Query(Box::new(n)))
}

fn fields(s: &str) -> Result<Vec<Field>, String> {
    let names: Vec<&str> = s.split('~').map(str::trim).filter(|n| !n.is_empty()).collect();
    if names.is_empty() {
        return Err("“<>” has no tag in it".into());
    }
    names
        .into_iter()
        .map(|n| match n.strip_prefix('#') {
            Some(num) => NumTag::named(num).map(Field::Number),
            None => Tag::named(n).map(Field::Tag),
        }
        .ok_or_else(|| format!("there's no tag called “{n}”")))
        .collect()
}

fn value(f: Field, t: &Track, cx: &Ctx) -> String {
    match f {
        // Two figures, so names sort in order.
        Field::Tag(Tag::TrackNumber) => t.track_no.map(|n| format!("{n:02}")).unwrap_or_default(),
        Field::Tag(tag) => tag.values(t, cx).join(", "),
        Field::Number(n) => n.value(t).map(trim_number).unwrap_or_default(),
    }
}

fn joined(fs: &[Field], t: &Track, cx: &Ctx) -> String {
    fs.iter().map(|&f| value(f, t, cx)).filter(|v| !v.is_empty()).collect::<Vec<_>>().join(" - ")
}

fn render(parts: &[Part], t: &Track, cx: &Ctx, path: bool, out: &mut String) {
    for p in parts {
        match p {
            Part::Text(s) => out.push_str(s),
            Part::Tags(fs) => {
                let v = joined(fs, t, cx);
                if path { out.push_str(&v.replace(['/', '\\'], "_")) } else { out.push_str(&v) }
            }
            Part::If(test, then, other) => {
                let yes = match test {
                    Test::Has(fs) => !joined(fs, t, cx).is_empty(),
                    Test::Query(q) => q.matches(t, cx),
                };
                render(if yes { then } else { other }, t, cx, path, out);
            }
            Part::First(choices) => {
                for c in choices {
                    let from = out.len();
                    render(c, t, cx, path, out);
                    if out.len() > from {
                        break;
                    }
                }
            }
        }
    }
}

/// Reads tags out of file paths: `<artist>/<album>/<tracknumber>. <title>`. A `<_>` stands for
/// something to pass over.
#[derive(Debug, Clone)]
pub struct FromPath {
    re: Regex,
    tags: Vec<Option<Tag>>,
    /// How many folders up the pattern reaches.
    folders: usize,
}

impl FromPath {
    pub fn new(s: &str) -> Result<FromPath, String> {
        let s = s.trim().replace('\\', "/");
        let mut re = String::from("^");
        let mut tags = Vec::new();
        let mut rest = s.as_str();
        while let Some(open) = rest.find('<') {
            let close = rest[open..].find('>').ok_or("a “<” has no “>”")? + open;
            re.push_str(&regex::escape(&rest[..open]));
            let name = &rest[open + 1..close];
            if name == "_" {
                tags.push(None);
                re.push_str("([^/]+?)");
            } else {
                let tag = Tag::named(name).filter(|t| set(*t, "").is_some()).ok_or_else(|| format!("“{name}” isn't a tag a file can be given"))?;
                if tags.contains(&Some(tag)) {
                    return Err(format!("“{name}” is there twice"));
                }
                tags.push(Some(tag));
                re.push_str(match tag {
                    Tag::TrackNumber | Tag::DiscNumber => "([0-9]{1,3})",
                    Tag::Date => "([0-9]{4})",
                    _ => "([^/]+?)",
                });
            }
            rest = &rest[close + 1..];
        }
        if tags.iter().all(Option::is_none) {
            return Err("there are no tags in the pattern".into());
        }
        re.push_str(&regex::escape(rest));
        re.push('$');
        Ok(FromPath { re: Regex::new(&re).map_err(|e| e.to_string())?, tags, folders: s.matches('/').count() })
    }

    /// The tags the path gives, or None if it isn't laid out that way.
    pub fn read(&self, path: &Path) -> Option<TagEdit> {
        let whole = path.with_extension("");
        let parts: Vec<String> = whole.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let tail = parts[parts.len().checked_sub(self.folders + 1)?..].join("/");
        let found = self.re.captures(&tail)?;
        let mut edit = TagEdit::default();
        for (i, tag) in self.tags.iter().enumerate() {
            if let Some(tag) = tag {
                edit = edit.and(set(*tag, found[i + 1].trim())?);
            }
        }
        Some(edit)
    }
}

/// A change of one tag, if it's one that can be changed.
fn set(tag: Tag, v: &str) -> Option<TagEdit> {
    let e = TagEdit::default();
    let s = Some(v.to_string());
    let n = Some(v.parse().unwrap_or(0));
    Some(match tag {
        Tag::Title => TagEdit { title: s, ..e },
        Tag::Artist => TagEdit { artist: s, ..e },
        Tag::Album => TagEdit { album: s, ..e },
        Tag::AlbumArtist => TagEdit { album_artist: s, ..e },
        Tag::Genre => TagEdit { genre: s, ..e },
        Tag::Composer => TagEdit { composer: s, ..e },
        Tag::Performer => TagEdit { performer: s, ..e },
        Tag::Conductor => TagEdit { conductor: s, ..e },
        Tag::Grouping => TagEdit { grouping: s, ..e },
        Tag::Comment => TagEdit { comment: s, ..e },
        Tag::Date => TagEdit { year: n, ..e },
        Tag::TrackNumber => TagEdit { track_no: n, ..e },
        Tag::DiscNumber => TagEdit { disc_no: n, ..e },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;

    fn show(p: &str) -> String {
        let mut lib = Library::default();
        lib.add(Track { path: "/m/x.mp3".into(), title: "AC/DC".into(), artist: "A".into(), genre: "Classical".into(), composer: "Bach".into(), track_no: Some(3), plays: 7, ..Track::default() });
        Pattern::new(p).unwrap().show(&lib.tracks[0], &Ctx::new(&lib))
    }

    #[test]
    fn tags_fill_in_and_join() {
        assert_eq!(show("<tracknumber>. <title>"), "03. AC/DC");
        assert_eq!(show("<title~album~artist>"), "AC/DC - A");
        assert_eq!(show("<~#plays> plays \\<3"), "7 plays <3");
    }

    #[test]
    fn choices_depend_on_tags_or_searches() {
        assert_eq!(show("<album|[<album>] ><title>"), "AC/DC");
        assert_eq!(show("<album|<album>|No Album>"), "No Album");
        assert_eq!(show("<genre=classical|<composer>|<artist>>"), "Bach");
        assert_eq!(show(r"<artist=\|(x, a)|yes|no>"), "yes");
        assert_eq!(show(r"<#(plays \> 9)|many|few>"), "few");
        assert_eq!(show("<<albumartist>||<album>||<artist>>"), "A");
        assert_eq!(show("<<albumartist>||nobody>"), "nobody");
    }

    #[test]
    fn slashes_in_tags_dont_make_folders() {
        let mut lib = Library::default();
        lib.add(Track { path: "/m/x.mp3".into(), title: "AC/DC".into(), artist: "A".into(), ..Track::default() });
        assert_eq!(Pattern::new("<artist>/<title>").unwrap().path(&lib.tracks[0], &Ctx::new(&lib)), "A/AC_DC");
    }

    #[test]
    fn mistakes_are_told() {
        for p in ["<title", "title>", "<nonsense>", "<>", "<a|b|c|d>", "<genre=/(/|x>"] {
            assert!(Pattern::new(p).is_err(), "{p}");
        }
        assert!(Pattern::new(&"<a|".repeat(10_000)).is_err());
    }

    #[test]
    fn paths_give_tags() {
        let e = FromPath::new("<artist>/<album>/<tracknumber>. <title>").unwrap().read(Path::new("/m/Abba/Gold/07. S.O.S.mp3")).unwrap();
        assert_eq!((e.artist.as_deref(), e.album.as_deref(), e.track_no, e.title.as_deref()), (Some("Abba"), Some("Gold"), Some(7), Some("S.O.S")));
        let e = FromPath::new("<_> - <title>").unwrap().read(Path::new("/m/Abba - One - Two.mp3")).unwrap();
        assert_eq!((e.artist, e.title.as_deref()), (None, Some("One - Two")));
        assert!(FromPath::new("<tracknumber> <title>").unwrap().read(Path::new("/m/Song.mp3")).is_none());
        assert!(FromPath::new("no tags").is_err());
        assert!(FromPath::new("<length>").is_err());
        assert!(FromPath::new("<title> <title>").is_err());
    }
}
