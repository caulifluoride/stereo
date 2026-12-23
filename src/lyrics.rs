//! A song's words: from an `.lrc` or `.txt` file beside it, or its tags. Lines with times on
//! them (`[01:23.45]`) follow the song.

use std::path::Path;

use lofty::prelude::*;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    /// Each line, and when it's sung, in seconds, if the words say. In order.
    pub lines: Vec<(Option<f32>, String)>,
}

impl Lyrics {
    /// The words of the song in `path`, if it has any.
    pub fn read(path: &Path) -> Option<Lyrics> {
        let beside = ["lrc", "txt"].into_iter().filter_map(|e| std::fs::read(path.with_extension(e)).ok()).map(|b| crate::m3u::decode(&b));
        let tagged = || {
            let f = lofty::read_from_path(path).ok()?;
            f.tags().iter().find_map(|t| t.get_string(ItemKey::Lyrics).or_else(|| t.get_string(ItemKey::UnsyncLyrics)).map(str::to_string))
        };
        beside.map(|t| Lyrics::parse(&t)).chain(tagged().map(|t| Lyrics::parse(&t))).find(|l| !l.lines.is_empty())
    }

    pub fn parse(text: &str) -> Lyrics {
        let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
        let mut lines = Vec::new();
        let mut offset = 0.0;
        for line in text.lines() {
            let mut rest = line.trim();
            let mut times = Vec::new();
            let mut about = false;
            while let Some((inside, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
                if let Some(t) = time(inside) {
                    times.push(t);
                } else if let Some((key, v)) = inside.split_once(':').filter(|(k, _)| times.is_empty() && k.chars().all(|c| c.is_ascii_alphabetic())) {
                    // [ar:Artist] and the like; a positive offset brings the words forward.
                    about = true;
                    if key.eq_ignore_ascii_case("offset") {
                        offset = v.trim().parse::<f32>().unwrap_or(0.0) / 1000.0;
                    }
                } else {
                    break;
                }
                rest = after.trim_start();
            }
            if times.is_empty() {
                if !about || !rest.is_empty() {
                    lines.push((None, rest.to_string()));
                }
            } else {
                let words = plain(rest);
                lines.extend(times.into_iter().map(|t| (Some(t), words.clone())));
            }
        }
        if lines.iter().any(|(t, _)| t.is_some()) {
            // A line sung twice is written once, with both times. Lines without times among
            // those with are notes about the file.
            lines.retain(|(t, _)| t.is_some());
            for (t, _) in &mut lines {
                *t = t.map(|t| (t - offset).max(0.0));
            }
            lines.sort_by(|a, b| a.0.unwrap_or(0.0).total_cmp(&b.0.unwrap_or(0.0)));
        }
        while lines.last().is_some_and(|(t, l)| t.is_none() && l.is_empty()) {
            lines.pop();
        }
        let blank = lines.iter().take_while(|(t, l)| t.is_none() && l.is_empty()).count();
        lines.drain(..blank);
        Lyrics { lines }
    }

    /// The line being sung `at` seconds in.
    pub fn line_at(&self, at: f32) -> Option<usize> {
        // A touch early, so a line shows as it starts rather than after.
        self.lines.iter().rposition(|(t, _)| t.is_some_and(|t| t <= at + 0.15))
    }
}

/// `01:23.45` or `1:23`, in seconds.
fn time(s: &str) -> Option<f32> {
    let (m, sec) = s.split_once(':')?;
    let sec = sec.replace(':', ".");
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.');
    (ok(m) && ok(&sec)).then(|| Some(m.parse::<f32>().ok()? * 60.0 + sec.parse::<f32>().ok()?))?
}

/// A line without the times some files put on each word (`<01:23.45>`).
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        match rest[i + 1..].split_once('>').filter(|(t, _)| time(t).is_some()) {
            Some((_, after)) => rest = after,
            None => {
                out.push('<');
                rest = &rest[i + 1..];
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_lines_follow_the_song() {
        let l = Lyrics::parse("[ar:Someone]\n[offset:+500]\n[00:10.50][01:00.5]Chorus\n[00:20]Ve<00:21.0>rse  two\n[00:01.5]\n");
        let t: Vec<_> = l.lines.iter().map(|(t, s)| (t.unwrap(), s.as_str())).collect();
        assert_eq!(t, [(1.0, ""), (10.0, "Chorus"), (19.5, "Verse two"), (60.0, "Chorus")]);
        assert_eq!(l.line_at(0.0), None);
        assert_eq!(l.line_at(12.0), Some(1));
        assert_eq!(l.line_at(500.0), Some(3));
    }

    #[test]
    fn plain_words_stay_as_written() {
        let l = Lyrics::parse("\n\nOne\r\n\r\n[Chorus]\r\nTwo <3\n\n");
        assert_eq!(l.lines.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["One", "", "[Chorus]", "Two <3"]);
        assert_eq!(l.line_at(99.0), None);
        assert!(Lyrics::parse(" \n").lines.is_empty());
    }

    #[test]
    fn words_beside_the_song_are_found() {
        let dir = std::env::temp_dir().join(format!("stereo-words-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("s.lrc"), "[00:01]Hi").unwrap();
        assert_eq!(Lyrics::read(&dir.join("s.mp3")).unwrap().lines, [(Some(1.0), "Hi".to_string())]);
        assert_eq!(Lyrics::read(&dir.join("t.mp3")), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
