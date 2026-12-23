//! Playlists in and out as M3U files: the extended kind (`#EXTM3U`, with each song's length
//! and name), as UTF-8 (`.m3u8`, or `.m3u` read the same way). Paths written are absolute;
//! paths read may be relative to the playlist file's folder, or `file://` links. PLS and XSPF
//! playlists are read too, and XSPF written.

use std::path::{Path, PathBuf};

use crate::library::Library;

/// The playlist file's text.
pub fn write(lib: &Library, ids: &[u64]) -> String {
    let mut out = String::from("#EXTM3U\n");
    for t in ids.iter().filter_map(|&id| lib.get(id)) {
        let name = if t.artist.is_empty() { t.title.clone() } else { format!("{} - {}", t.artist, t.title) };
        out.push_str(&format!("#EXTINF:{},{}\n{}\n", t.duration.round() as i64, name.replace('\n', " "), t.path.display()));
    }
    out
}

/// The playlist as XSPF.
pub fn write_xspf(lib: &Library, ids: &[u64], name: &str) -> String {
    let mut out = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<playlist version=\"1\" xmlns=\"http://xspf.org/ns/0/\">\n  <title>{}</title>\n  <trackList>\n", escape_xml(name));
    for t in ids.iter().filter_map(|&id| lib.get(id)) {
        out.push_str(&format!("    <track><location>file://{}</location><title>{}</title><creator>{}</creator><album>{}</album><duration>{}</duration></track>\n", escape_path(&t.path), escape_xml(&t.title), escape_xml(&t.artist), escape_xml(&t.album), (t.duration * 1000.0).round() as i64));
    }
    out.push_str("  </trackList>\n</playlist>\n");
    out
}

/// Text as XML holds it, without the control characters it can't.
fn escape_xml(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A path as a link has it, every byte that isn't plain written `%20`.
fn escape_path(p: &Path) -> String {
    p.to_string_lossy().bytes().map(|b| if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The songs a playlist file of any kind lists, told by what's in it.
pub fn read_any(text: &str, dir: &Path) -> Vec<PathBuf> {
    let start = text.trim_start_matches('\u{feff}').trim_start();
    if start.to_ascii_lowercase().starts_with("[playlist]") {
        // FileN=path, in the order of their numbers.
        let mut files: Vec<(u32, &str)> = start.lines().filter_map(|l| {
            let (k, v) = l.trim().split_once('=')?;
            Some((k.trim().to_ascii_lowercase().strip_prefix("file")?.parse().ok()?, v.trim()))
        }).collect();
        files.sort_by_key(|(n, _)| *n);
        return files.into_iter().map(|(_, p)| locate(p, dir)).collect();
    }
    if start.starts_with('<') {
        let mut out = Vec::new();
        let mut rest = start;
        while let Some((_, after)) = rest.split_once("<location>") {
            let Some((at, more)) = after.split_once("</location>") else { break };
            let at = at.trim().replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
            // Relative locations are links too, with their spaces as %20.
            out.push(if at.contains("://") { locate(&at, dir) } else { locate(&unescape(&at), dir) });
            rest = more;
        }
        return out;
    }
    read(text, dir)
}

/// A playlist file's bytes as text: UTF-8, or Latin-1 as old `.m3u` files are.
pub fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// The songs a playlist file lists, as paths, in order.
pub fn read(text: &str, dir: &Path) -> Vec<PathBuf> {
    text.lines()
        .map(|l| l.trim().trim_start_matches('\u{feff}'))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| locate(l, dir))
        .collect()
}

/// The file a playlist's line means.
fn locate(l: &str, dir: &Path) -> PathBuf {
    let l = l.strip_prefix("file://").map(|l| unescape(l.strip_prefix("localhost").unwrap_or(l))).unwrap_or_else(|| l.to_string());
    let p = PathBuf::from(l);
    if p.is_absolute() { p } else { dir.join(p) }
}

/// `%20` and friends back to bytes.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Track;

    #[test]
    fn playlists_go_out_and_come_back() {
        let mut lib = Library::default();
        let a = lib.add(Track { path: "/m/a song.mp3".into(), title: "A".into(), artist: "Abba".into(), duration: 61.4, ..Track::default() }).unwrap();
        let b = lib.add(Track { path: "/m/b.flac".into(), title: "B".into(), duration: 5.0, ..Track::default() }).unwrap();
        let text = write(&lib, &[b, a]);
        assert_eq!(text, "#EXTM3U\n#EXTINF:5,B\n/m/b.flac\n#EXTINF:61,Abba - A\n/m/a song.mp3\n");
        assert_eq!(read(&text, Path::new("/x")), [PathBuf::from("/m/b.flac"), PathBuf::from("/m/a song.mp3")]);
    }

    #[test]
    fn old_playlists_read_as_latin_1() {
        assert_eq!(decode(b"caf\xe9.mp3"), "café.mp3");
        assert_eq!(decode("café.mp3".as_bytes()), "café.mp3");
    }

    #[test]
    fn relative_paths_and_links_resolve() {
        let text = "\u{feff}#EXTM3U\r\nsub/one.mp3\r\n\r\nfile:///m/two%20songs.mp3\r\n";
        assert_eq!(read(text, Path::new("/lists")), [PathBuf::from("/lists/sub/one.mp3"), PathBuf::from("/m/two songs.mp3")]);
    }

    #[test]
    fn pls_and_xspf_are_read() {
        let dir = Path::new("/lists");
        let pls = "[playlist]\nFile2=/m/b.mp3\nTitle1=x\nFile1=a.mp3\nNumberOfEntries=2\n";
        assert_eq!(read_any(pls, dir), [PathBuf::from("/lists/a.mp3"), "/m/b.mp3".into()]);
        let mut lib = Library::default();
        let id = lib.add(crate::library::Track { path: "/m/Ça & <that> 100%.mp3".into(), title: "A & B".into(), ..Default::default() }).unwrap();
        let x = write_xspf(&lib, &[id], "R&B");
        assert!(x.contains("<title>R&amp;B</title>"));
        assert_eq!(read_any(&x, dir), [PathBuf::from("/m/Ça & <that> 100%.mp3")]);
        assert_eq!(read_any("#EXTM3U\nc.mp3\n", dir), [PathBuf::from("/lists/c.mp3")]);
    }
}
