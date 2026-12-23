//! Work on many files at once: renaming them from their tags, reading tags out of their names,
//! and numbering tracks. This is the working out; [`crate::filesdialog`] shows it before
//! anything's done.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::library::{Library, TagEdit, TrackId};
use crate::pattern::{FromPath, Pattern};
use crate::tags::{Ctx, strip_accents};

/// What's changed in new file names besides the pattern.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(default)]
pub struct Clean {
    pub underscores: bool,
    /// Leave out what Windows can't have in a name.
    pub windows: bool,
    pub accents: bool,
    pub lowercase: bool,
}

/// The longest name most file systems take, in bytes.
const LONGEST: usize = 255;

/// One part of a path, made fit to be a name. Empty if nothing's left of it.
fn clean(part: &str, how: Clean, room: usize) -> String {
    let mut s: String = part.chars().map(|c| if c.is_control() || c == '/' { '_' } else { c }).collect();
    if how.windows || cfg!(windows) {
        s = s.chars().map(|c| if r#"\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
        s = s.trim_end_matches(['.', ' ']).to_string();
    }
    if how.accents {
        s = strip_accents(&s);
    }
    if how.lowercase {
        s = s.to_lowercase();
    }
    s = s.trim().to_string();
    if how.underscores {
        s = s.replace(' ', "_");
    }
    while s.len() > room {
        s.pop();
    }
    if s.chars().all(|c| c == '.') { String::new() } else { s }
}

/// A song's file, and where it would go or why it can't.
#[derive(Debug, Clone, PartialEq)]
pub struct Move {
    pub from: PathBuf,
    pub to: Result<PathBuf, String>,
}

/// Where each song's file goes by `pattern`. One without a `/` renames files where they are; one
/// with starts from the library folder the song is in, unless it's a whole path (`/…` or `~/…`).
pub fn plan(lib: &Library, ids: &[TrackId], pattern: &str, how: Clean) -> Result<Vec<Move>, String> {
    let pattern = pattern.trim();
    let whole = pattern.starts_with('/') || pattern.starts_with("~/");
    let foldered = pattern.contains('/');
    let home = rune::dirs::home();
    let base = match (whole, pattern.strip_prefix("~/")) {
        (_, Some(_)) => home.clone().ok_or("there's no home folder")?,
        _ => PathBuf::from("/"),
    };
    let p = Pattern::new(pattern.strip_prefix("~/").unwrap_or(pattern))?;
    let cx = Ctx::new(lib);
    let mut taken: HashMap<PathBuf, usize> = HashMap::new();
    let mut out: Vec<Move> = Vec::new();
    for t in ids.iter().filter_map(|&id| lib.get(id)) {
        let to = (|| {
            let ext = t.path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
            let dir = if whole {
                base.clone()
            } else if foldered {
                lib.folders.iter().find(|f| t.path.starts_with(f)).cloned().ok_or("it isn't in a library folder; start the pattern with / or ~/")?
            } else {
                t.path.parent().map(Path::to_path_buf).unwrap_or_default()
            };
            let text = p.path(t, &cx);
            let mut parts: Vec<&str> = text.split('/').collect();
            let name = clean(parts.pop().unwrap_or_default(), how, LONGEST - ext.len().min(LONGEST));
            if name.is_empty() {
                return Err("the pattern leaves it without a name".to_string());
            }
            let dir = parts.into_iter().map(|p| clean(p, how, LONGEST)).filter(|p| !p.is_empty()).fold(dir, |d, p| d.join(p));
            Ok(dir.join(format!("{name}{ext}")))
        })();
        if let Ok(to) = &to {
            *taken.entry(to.clone()).or_default() += 1;
        }
        out.push(Move { from: t.path.clone(), to });
    }
    for m in &mut out {
        let Ok(to) = &m.to else { continue };
        // On a file system that ignores case, a change of case finds the file itself there.
        let same = to.to_string_lossy().to_lowercase() == m.from.to_string_lossy().to_lowercase();
        if taken[to] > 1 {
            m.to = Err(format!("several songs would be called {}", name(to)));
        } else if *to != m.from && !same && to.exists() {
            m.to = Err(format!("there's already a file called {}", name(to)));
        }
    }
    Ok(out)
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Moves a file, across file systems if it must, never over another.
fn shift(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let same = to.to_string_lossy().to_lowercase() == from.to_string_lossy().to_lowercase();
    if to.exists() && !same {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    match std::fs::rename(from, to) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            copy_new(from, to)?;
            std::fs::remove_file(from)
        }
        r => r,
    }
}

/// Copies a file to one that mustn't be there yet; a copy that fails leaves nothing behind.
pub fn copy_new(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    let copied = std::fs::File::open(from).and_then(|mut f| std::io::copy(&mut f, &mut out)).and_then(|_| out.sync_all());
    if copied.is_err() {
        drop(out);
        let _ = std::fs::remove_file(to);
    }
    copied
}

/// Renames files as planned, lyrics beside them too, and takes away folders that leaves empty
/// (but never one of `keep`). Returns the moves made, and what couldn't be and why.
pub fn rename(moves: Vec<Move>, keep: &HashSet<PathBuf>) -> (Vec<(PathBuf, PathBuf)>, Vec<String>) {
    let (mut done, mut failed) = (Vec::new(), Vec::new());
    for m in moves {
        let Ok(to) = m.to else { continue };
        if to == m.from {
            continue;
        }
        if let Err(e) = shift(&m.from, &to) {
            failed.push(format!("{}: {e}", name(&m.from)));
            continue;
        }
        for ext in ["lrc", "txt"] {
            let (words, new) = (m.from.with_extension(ext), to.with_extension(ext));
            if words.is_file()
                && let Err(e) = shift(&words, &new)
            {
                failed.push(format!("{}: {e}", name(&words)));
            }
        }
        let mut dir = m.from.parent();
        while let Some(d) = dir.filter(|d| !keep.contains(*d)) {
            // Fails, as it should, on a folder with anything in it.
            if std::fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
        done.push((m.from, to));
    }
    (done, failed)
}

/// The tags each song's path gives by `pattern`; None for a song it doesn't fit.
pub fn from_paths(lib: &Library, ids: &[TrackId], pattern: &str, underscores: bool) -> Result<Vec<(TrackId, Option<TagEdit>)>, String> {
    let p = FromPath::new(pattern)?;
    Ok(ids
        .iter()
        .filter_map(|&id| lib.get(id))
        .map(|t| {
            let path = if underscores { PathBuf::from(t.path.to_string_lossy().replace('_', " ")) } else { t.path.clone() };
            (t.id, p.read(&path))
        })
        .collect())
}

/// Numbers songs in order from `first`.
pub fn number(ids: &[TrackId], first: u32) -> Vec<(TrackId, TagEdit)> {
    ids.iter().zip(first..).map(|(&id, n)| (id, TagEdit { track_no: Some(n), ..TagEdit::default() })).collect()
}

/// Copies songs into `dir`, numbered in order, with a playlist of them. Returns how many were
/// copied, and what couldn't be and why.
pub fn export(songs: &[(PathBuf, String)], list: &str, dir: &Path) -> (usize, Vec<String>) {
    let how = Clean { windows: true, ..Clean::default() };
    let figures = songs.len().to_string().len().max(2);
    let (mut lines, mut failed) = (vec!["#EXTM3U".to_string()], Vec::new());
    for (i, (from, title)) in songs.iter().enumerate() {
        let ext = from.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let to = format!("{:0figures$} {}{ext}", i + 1, clean(title, how, 180));
        match copy_new(from, &dir.join(&to)) {
            Ok(()) => lines.push(to),
            Err(e) => failed.push(format!("{to}: {e}")),
        }
    }
    let list = dir.join(format!("{}.m3u8", Some(clean(list, how, 180)).filter(|n| !n.is_empty()).unwrap_or_else(|| "playlist".into())));
    let copied = lines.len() - 1;
    if !list.exists()
        && let Err(e) = std::fs::write(&list, lines.join("\n") + "\n")
    {
        failed.push(format!("{}: {e}", name(&list)));
    }
    (copied, failed)
}

/// A path as it's best shown: from the library folder it's in, if it's in one.
pub fn short(lib: &Library, p: &Path) -> String {
    let rest = lib.folders.iter().find_map(|f| p.strip_prefix(f).ok()).unwrap_or(p);
    rest.components().filter(|c| !matches!(c, Component::CurDir)).collect::<PathBuf>().display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Track;

    struct Dir(PathBuf);

    impl Dir {
        fn new(n: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("stereo-{n}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn lib(&self, songs: &[(&str, &str, u32)]) -> Library {
            let mut lib = Library::default();
            lib.folders.push(self.0.clone());
            for (file, title, n) in songs {
                let path = self.0.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, file).unwrap();
                lib.add(Track { path, title: (*title).into(), artist: "AC/DC".into(), track_no: Some(*n), ..Track::default() });
            }
            lib
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ids(lib: &Library) -> Vec<TrackId> {
        lib.tracks.iter().map(|t| t.id).collect()
    }

    #[test]
    fn files_move_with_their_lyrics_and_empty_folders_go() {
        let d = Dir::new("rename");
        let lib = d.lib(&[("in/deep/x.mp3", "What?", 1), ("in/deep/y.mp3", "Two", 2)]);
        std::fs::write(d.0.join("in/deep/x.lrc"), "la").unwrap();
        let plan = plan(&lib, &ids(&lib), "<artist>/<tracknumber>. <title>", Clean { windows: true, ..Clean::default() }).unwrap();
        assert_eq!(plan[0].to, Ok(d.0.join("AC_DC/01. What_.mp3")));
        let (done, failed) = rename(plan, &HashSet::from([d.0.clone()]));
        assert_eq!((done.len(), failed.len()), (2, 0));
        assert!(d.0.join("AC_DC/01. What_.lrc").exists());
        assert!(!d.0.join("in").exists());
        assert!(d.0.exists());
    }

    #[test]
    fn nothing_is_ever_written_over() {
        let d = Dir::new("clash");
        let lib = d.lib(&[("a.mp3", "Same", 1), ("b.mp3", "Same", 2), ("c.mp3", "Other", 3)]);
        std::fs::write(d.0.join("Other.mp3"), "someone else's").unwrap();
        let moves = plan(&lib, &ids(&lib), "<title>", Clean::default()).unwrap();
        assert!(moves.iter().all(|m| m.to.is_err()), "{moves:?}");
        // Even if one turns up after the plan was made.
        let (done, failed) = rename(vec![Move { from: d.0.join("c.mp3"), to: Ok(d.0.join("Other.mp3")) }], &HashSet::new());
        assert_eq!((done.len(), failed.len()), (0, 1));
        assert_eq!(std::fs::read_to_string(d.0.join("Other.mp3")).unwrap(), "someone else's");
        assert_eq!(std::fs::read_to_string(d.0.join("c.mp3")).unwrap(), "c.mp3");
    }

    #[test]
    fn names_are_fit_to_use() {
        let all = Clean { underscores: true, windows: true, accents: true, lowercase: true };
        assert_eq!(clean("Björk: Hyper… ", all, 255), "bjork__hyper…");
        assert_eq!(clean("..", Clean::default(), 255), "");
        assert_eq!(clean("éé", Clean::default(), 3), "é", "cut between letters");
        let d = Dir::new("names");
        let lib = d.lib(&[("a.mp3", "T", 1)]);
        assert!(plan(&lib, &ids(&lib), "<album>", Clean::default()).unwrap()[0].to.is_err());
        assert_eq!(plan(&lib, &ids(&lib), "/x/../y/<title>", Clean::default()).unwrap()[0].to, Ok(PathBuf::from("/x/y/T.mp3")));
        assert!(plan(&lib, &ids(&lib), "<nonsense>", Clean::default()).is_err());
    }

    #[test]
    fn playlists_export_to_a_folder_in_order() {
        let d = Dir::new("export");
        d.lib(&[("a.mp3", "A", 1), ("b.mp3", "B", 2)]);
        let out = d.0.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let songs = vec![(d.0.join("b.mp3"), "X - B?".to_string()), (d.0.join("gone.mp3"), "G".into()), (d.0.join("a.mp3"), "A".into())];
        let (n, failed) = export(&songs, "Mix", &out);
        assert_eq!((n, failed.len()), (2, 1));
        assert_eq!(std::fs::read_to_string(out.join("Mix.m3u8")).unwrap(), "#EXTM3U\n01 X - B_.mp3\n03 A.mp3\n");
        assert!(!out.join("02 G.mp3").exists());
    }
}
