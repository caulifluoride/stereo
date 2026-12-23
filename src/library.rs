//! The music library: every track Stereo knows, the playlists made from them, and reading
//! tags off audio files. A scan walks folders on a worker thread and hands back tracks in
//! batches; the UI thread gives them ids and folds them in, skipping files it already has.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{SystemTime, UNIX_EPOCH};

use lofty::prelude::*;
use serde::{Deserialize, Serialize};

use crate::party::Party;
use crate::smart::SmartList;

pub type TrackId = u64;

/// The extensions a scan picks up: what symphonia decodes.
pub const AUDIO: &[&str] = &["mp3", "flac", "ogg", "oga", "opus", "m4a", "mp4", "aac", "wav", "aif", "aiff", "caf", "mka", "webm"];

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Track {
    pub id: TrackId,
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub composer: String,
    pub performer: String,
    pub conductor: String,
    pub grouping: String,
    pub comment: String,
    pub year: Option<u32>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub bpm: Option<f32>,
    /// Kilobits a second.
    pub bitrate: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    /// Seconds.
    pub duration: f32,
    /// Bytes on disk.
    pub size: u64,
    /// When the file was last changed, in Unix milliseconds, as last read.
    pub modified: Option<u64>,
    /// 0 to 5 stars.
    pub rating: u8,
    pub plays: u32,
    pub skips: u32,
    /// Unix seconds.
    pub last_played: Option<u64>,
    pub last_started: Option<u64>,
    pub added: u64,
    /// Places in the song to come back to, in order.
    pub bookmarks: Vec<Bookmark>,
    /// The rating between the stars, 0 to 1, that automatic rating moves; none once it's rated
    /// by hand.
    pub score: Option<f32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Bookmark {
    /// Seconds in.
    pub at: f32,
    pub name: String,
}

impl Track {
    /// The artist an album files under: its album artist, else the track's own.
    pub fn album_artist_or_artist(&self) -> &str {
        if self.album_artist.is_empty() { &self.artist } else { &self.album_artist }
    }

    /// The kind of file it is: "FLAC".
    pub fn kind(&self) -> String {
        self.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default()
    }

    /// Rates the song by hand, 0 to 5 stars.
    pub fn rate(&mut self, stars: u8) {
        self.rating = stars.min(5);
        self.score = None;
    }

    /// Moves the rating a little up for a play or down for a skip: half the way that's left
    /// to the nearer end, so it takes a run of either to reach one or five stars. An unrated
    /// song starts from the middle.
    pub fn nudge_rating(&mut self, up: bool) {
        let r = self.score.unwrap_or(if self.rating == 0 { 0.5 } else { f32::from(self.rating) / 5.0 }).clamp(0.02, 0.98);
        let by = r.min(1.0 - r) / 2.0;
        let r = if up { r + by } else { r - by };
        self.score = Some(r);
        self.rating = (r * 5.0).round().clamp(1.0, 5.0) as u8;
    }

    /// Fills an empty name, album or artist from the file's name and its folders'.
    fn name_from_path(&mut self) {
        let name = |s: Option<&std::ffi::OsStr>| s.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let parent = |n: usize| name(self.path.ancestors().nth(n).and_then(|p| p.file_name()));
        let (title, album, artist) = (name(self.path.file_stem()), parent(1), parent(2));
        for (field, from) in [(&mut self.title, title), (&mut self.album, album), (&mut self.artist, artist)] {
            if field.is_empty() {
                *field = from;
            }
        }
    }

    /// Takes the tags and file facts a fresh read found, keeping this copy's id, rating, play
    /// counts and dates: what only the app knows about the song.
    pub fn take_tags_from(&mut self, fresh: &Track) {
        self.title = fresh.title.clone();
        self.artist = fresh.artist.clone();
        self.album = fresh.album.clone();
        self.album_artist = fresh.album_artist.clone();
        self.genre = fresh.genre.clone();
        self.composer = fresh.composer.clone();
        self.performer = fresh.performer.clone();
        self.conductor = fresh.conductor.clone();
        self.grouping = fresh.grouping.clone();
        self.comment = fresh.comment.clone();
        self.bpm = fresh.bpm;
        self.bitrate = fresh.bitrate;
        self.sample_rate = fresh.sample_rate;
        self.bit_depth = fresh.bit_depth;
        self.channels = fresh.channels;
        self.year = fresh.year;
        self.track_no = fresh.track_no;
        self.disc_no = fresh.disc_no;
        self.duration = fresh.duration;
        self.size = fresh.size;
        self.modified = fresh.modified;
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Playlist {
    pub id: u64,
    pub name: String,
    pub tracks: Vec<TrackId>,
}

#[derive(Serialize, Deserialize, Default, Debug)]
#[serde(default)]
pub struct Library {
    pub tracks: Vec<Track>,
    pub playlists: Vec<Playlist>,
    /// Smart playlists the user made.
    pub smart: Vec<SmartList>,
    /// Folders scanned before, rescanned on launch for new files.
    pub folders: Vec<PathBuf>,
    pub party: Party,
    /// Songs to play before the rest of the list, kept for next time.
    pub up_next: Vec<TrackId>,
    /// Files the user took out of the library that are still on disk, so rescans leave them out.
    pub removed: HashSet<PathBuf>,
    /// Which tags the songs were read for ([`TAGS_READ`]); fewer means reading them again.
    tags_read: u32,
    next_id: u64,
    #[serde(skip)]
    index: HashMap<TrackId, usize>,
    #[serde(skip)]
    paths: HashMap<PathBuf, TrackId>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Goes up when [`read_track`] reads more out of files than it did.
const TAGS_READ: u32 = 1;

impl Library {
    /// Rebuilds the lookups after loading or removing tracks.
    pub fn reindex(&mut self) {
        self.index = self.tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
        self.paths = self.tracks.iter().map(|t| (t.path.clone(), t.id)).collect();
        let top = self.tracks.iter().map(|t| t.id).chain(self.playlists.iter().map(|p| p.id)).chain(self.smart.iter().map(|p| p.id)).max().unwrap_or(0);
        self.next_id = self.next_id.max(top + 1);
    }

    pub fn get(&self, id: TrackId) -> Option<&Track> {
        self.index.get(&id).map(|&i| &self.tracks[i])
    }

    pub fn get_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.index.get(&id).map(|&i| &mut self.tracks[i])
    }

    pub fn contains_path(&self, p: &Path) -> bool {
        self.paths.contains_key(p)
    }

    fn fresh_id(&mut self) -> u64 {
        self.next_id = self.next_id.max(1);
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Adds a scanned track unless its file is already in the library. Returns its new id.
    pub fn add(&mut self, mut t: Track) -> Option<TrackId> {
        if self.paths.contains_key(&t.path) {
            return None;
        }
        t.id = self.fresh_id();
        if t.added == 0 {
            t.added = now();
        }
        self.removed.remove(&t.path);
        self.paths.insert(t.path.clone(), t.id);
        self.index.insert(t.id, self.tracks.len());
        let id = t.id;
        self.tracks.push(t);
        Some(id)
    }

    /// Takes tracks out of the library and out of every playlist.
    pub fn remove(&mut self, ids: &HashSet<TrackId>) {
        self.tracks.retain(|t| !ids.contains(&t.id));
        for p in &mut self.playlists {
            p.tracks.retain(|t| !ids.contains(t));
        }
        self.party.retain(|t| !ids.contains(&t));
        self.reindex();
    }

    pub fn new_playlist(&mut self, name: &str, tracks: Vec<TrackId>) -> u64 {
        let id = self.fresh_id();
        self.playlists.push(Playlist { id, name: name.into(), tracks });
        id
    }

    pub fn playlist(&self, id: u64) -> Option<&Playlist> {
        self.playlists.iter().find(|p| p.id == id)
    }

    pub fn playlist_mut(&mut self, id: u64) -> Option<&mut Playlist> {
        self.playlists.iter_mut().find(|p| p.id == id)
    }

    pub fn new_smart(&mut self, mut list: SmartList) -> u64 {
        list.id = self.fresh_id();
        let id = list.id;
        self.smart.push(list);
        id
    }

    pub fn smart_list(&self, id: u64) -> Option<&SmartList> {
        self.smart.iter().find(|p| p.id == id)
    }

    pub fn smart_mut(&mut self, id: u64) -> Option<&mut SmartList> {
        self.smart.iter_mut().find(|p| p.id == id)
    }

    /// A name no playlist has yet: "untitled playlist", then "untitled playlist 2" and on.
    pub fn untitled(&self) -> String {
        self.untitled_from("untitled playlist")
    }

    pub fn untitled_from(&self, base: &str) -> String {
        let taken = |n: &str| self.playlists.iter().any(|p| p.name == n) || self.smart.iter().any(|p| p.name == n);
        if !taken(base) {
            return base.into();
        }
        (2..).map(|i| format!("{base} {i}")).find(|n| !taken(n)).expect("some number is free")
    }

    pub fn by_path(&self, p: &Path) -> Option<TrackId> {
        self.paths.get(p).copied()
    }

    /// A file or folder moved on disk: the songs in it follow, keeping their ratings and play
    /// counts. Returns how many did.
    pub fn relocate(&mut self, from: &Path, to: &Path) -> usize {
        let mut moved = 0;
        for t in &mut self.tracks {
            let Ok(rest) = t.path.strip_prefix(from) else { continue };
            let new = if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) };
            if new == t.path || self.paths.contains_key(&new) {
                continue;
            }
            self.paths.remove(&t.path);
            self.paths.insert(new.clone(), t.id);
            t.path = new;
            moved += 1;
        }
        moved
    }

    pub fn remember_folder(&mut self, dir: &Path) {
        if !self.folders.iter().any(|f| dir.starts_with(f)) {
            self.folders.retain(|f| !f.starts_with(dir));
            self.folders.push(dir.to_path_buf());
        }
    }
}

/// Reads a file's tags and length. Files without tags take their name as the title and their
/// folders as the album and artist, as iTunes did.
pub fn read_track(path: &Path) -> Option<Track> {
    let tagged = lofty::read_from_path(path).ok()?;
    let mut t = Track { path: path.to_path_buf(), duration: tagged.properties().duration().as_secs_f32(), ..Track::default() };
    let p = tagged.properties();
    (t.bitrate, t.sample_rate, t.bit_depth, t.channels) = (p.audio_bitrate().or(p.overall_bitrate()), p.sample_rate(), p.bit_depth(), p.channels());
    t.size = std::fs::metadata(path).map_or(0, |m| m.len());
    t.modified = modified(path);
    if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
        let s = |v: Option<std::borrow::Cow<'_, str>>| v.map(|c| c.trim().to_string()).unwrap_or_default();
        t.title = s(tag.title());
        t.artist = s(tag.artist());
        t.album = s(tag.album());
        t.genre = s(tag.genre());
        t.album_artist = tag.get_string(ItemKey::AlbumArtist).map(|a| a.trim().to_string()).unwrap_or_default();
        let get = |k: ItemKey| tag.get_string(k).map(|a| a.trim().to_string()).unwrap_or_default();
        t.composer = get(ItemKey::Composer);
        t.performer = get(ItemKey::Performer);
        t.conductor = get(ItemKey::Conductor);
        t.grouping = get(ItemKey::ContentGroup);
        t.comment = get(ItemKey::Comment);
        t.bpm = [ItemKey::Bpm, ItemKey::IntegerBpm].into_iter().find_map(|k| get(k).parse().ok()).filter(|b| *b > 0.0);
        t.year = tag.date().map(|d| u32::from(d.year)).filter(|&y| y > 0);
        t.track_no = tag.track();
        t.disc_no = tag.disk();
    }
    t.name_from_path();
    Some(t)
}

/// The first picture embedded in a file: its front cover when it names one.
pub fn read_art(path: &Path) -> Option<Vec<u8>> {
    let tagged = lofty::read_from_path(path).ok()?;
    let tags = tagged.tags();
    let front = tags.iter().flat_map(|t| t.pictures()).find(|p| p.pic_type() == lofty::picture::PictureType::CoverFront);
    let any = || tags.iter().flat_map(|t| t.pictures()).next();
    if let Some(p) = front.or_else(any) {
        return Some(p.data().to_vec());
    }
    // Else a cover image beside it in the folder.
    let dir = path.parent()?;
    for name in ["cover.jpg", "cover.png", "folder.jpg", "folder.png", "front.jpg", "Cover.jpg", "Folder.jpg", "AlbumArt.jpg"] {
        if let Ok(b) = std::fs::read(dir.join(name)) {
            return Some(b);
        }
    }
    None
}

/// Tags to write to a file: each `Some` replaces what's there (an empty string or a zero
/// clears it), each `None` leaves it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TagEdit {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    pub performer: Option<String>,
    pub conductor: Option<String>,
    pub grouping: Option<String>,
    pub comment: Option<String>,
    pub year: Option<u32>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub bpm: Option<f32>,
    /// New front cover image bytes, or `Some(None)` to take the artwork out.
    pub cover: Option<Option<Vec<u8>>>,
}

impl TagEdit {
    pub fn is_empty(&self) -> bool {
        *self == TagEdit::default()
    }

    /// These changes and `more`'s, which win where both have one.
    pub fn and(self, more: TagEdit) -> TagEdit {
        TagEdit {
            title: more.title.or(self.title),
            artist: more.artist.or(self.artist),
            album: more.album.or(self.album),
            album_artist: more.album_artist.or(self.album_artist),
            genre: more.genre.or(self.genre),
            composer: more.composer.or(self.composer),
            performer: more.performer.or(self.performer),
            conductor: more.conductor.or(self.conductor),
            grouping: more.grouping.or(self.grouping),
            comment: more.comment.or(self.comment),
            year: more.year.or(self.year),
            track_no: more.track_no.or(self.track_no),
            disc_no: more.disc_no.or(self.disc_no),
            bpm: more.bpm.or(self.bpm),
            cover: more.cover.or(self.cover),
        }
    }

    /// The same changes in the library's copy of a song.
    pub fn apply(&self, t: &mut Track) {
        let set = |to: &mut String, v: &Option<String>| {
            if let Some(v) = v {
                *to = v.clone();
            }
        };
        set(&mut t.title, &self.title);
        set(&mut t.artist, &self.artist);
        set(&mut t.album, &self.album);
        set(&mut t.album_artist, &self.album_artist);
        set(&mut t.genre, &self.genre);
        set(&mut t.composer, &self.composer);
        set(&mut t.performer, &self.performer);
        set(&mut t.conductor, &self.conductor);
        set(&mut t.grouping, &self.grouping);
        set(&mut t.comment, &self.comment);
        if let Some(b) = self.bpm {
            t.bpm = (b > 0.0).then_some(b);
        }
        if let Some(y) = self.year {
            t.year = (y > 0).then_some(y);
        }
        if let Some(n) = self.track_no {
            t.track_no = (n > 0).then_some(n);
        }
        if let Some(n) = self.disc_no {
            t.disc_no = (n > 0).then_some(n);
        }
        // An emptied name reads as the file's own name, as a file with no title tag does.
        t.name_from_path();
    }
}

/// An error with its causes under it, as `failed to write to file: Permission denied`.
pub fn why(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut source = e.source();
    while let Some(e) = source {
        out.push_str(": ");
        out.push_str(&e.to_string());
        source = e.source();
    }
    out
}

/// Writes `edit` into the file's main tag, making one if it has none.
pub fn write_tags(path: &Path, edit: &TagEdit) -> Result<(), String> {
    use lofty::config::WriteOptions;
    use lofty::picture::{Picture, PictureType};
    use lofty::tag::Tag;
    let mut tagged = lofty::read_from_path(path).map_err(|e| why(&e))?;
    if tagged.primary_tag().is_none() {
        let kind = tagged.primary_tag_type();
        tagged.insert_tag(Tag::new(kind));
    }
    let tag = tagged.primary_tag_mut().ok_or("the file has no tag")?;
    let text = |tag: &mut Tag, v: &Option<String>, set: fn(&mut Tag, String), clear: fn(&mut Tag)| {
        match v.as_deref().map(str::trim) {
            Some("") => clear(tag),
            Some(v) => set(tag, v.to_string()),
            None => {}
        }
    };
    text(tag, &edit.title, |t, v| t.set_title(v), |t| t.remove_title());
    text(tag, &edit.artist, |t, v| t.set_artist(v), |t| t.remove_artist());
    text(tag, &edit.album, |t, v| t.set_album(v), |t| t.remove_album());
    text(tag, &edit.genre, |t, v| t.set_genre(v), |t| t.remove_genre());
    text(tag, &edit.album_artist, |t, v| { t.insert_text(ItemKey::AlbumArtist, v); }, |t| t.remove_key(ItemKey::AlbumArtist));
    // Not every format has a place for these. What it can hold is still saved.
    let mut no_place = Vec::new();
    for (name, value, key) in [
        ("composer", &edit.composer, ItemKey::Composer),
        ("performer", &edit.performer, ItemKey::Performer),
        ("conductor", &edit.conductor, ItemKey::Conductor),
        ("grouping", &edit.grouping, ItemKey::ContentGroup),
        ("comment", &edit.comment, ItemKey::Comment),
    ] {
        match value.as_deref().map(str::trim) {
            Some("") => tag.remove_key(key),
            Some(v) if !tag.insert_text(key, v.to_string()) => no_place.push(name),
            _ => {}
        }
    }
    if let Some(b) = edit.bpm {
        // Some formats hold whole beats only, some either; each takes the kind it knows.
        tag.remove_key(ItemKey::Bpm);
        tag.remove_key(ItemKey::IntegerBpm);
        if b > 0.0 {
            let exact = tag.insert_text(ItemKey::Bpm, crate::tags::trim_number(f64::from(b)));
            if !tag.insert_text(ItemKey::IntegerBpm, format!("{b:.0}")) && !exact {
                no_place.push("BPM");
            }
        }
    }
    match edit.year {
        Some(0) => tag.remove_date(),
        Some(y) => tag.set_date(lofty::tag::items::Timestamp { year: y.min(u32::from(u16::MAX)) as u16, ..Default::default() }),
        None => {}
    }
    match edit.track_no {
        Some(0) => tag.remove_track(),
        Some(n) => tag.set_track(n),
        None => {}
    }
    match edit.disc_no {
        Some(0) => tag.remove_disk(),
        Some(n) => tag.set_disk(n),
        None => {}
    }
    if let Some(cover) = &edit.cover {
        tag.remove_picture_type(PictureType::CoverFront);
        if let Some(bytes) = cover {
            tag.push_picture(Picture::unchecked(bytes.clone()).pic_type(PictureType::CoverFront).build());
        }
    }
    tagged.save_to_path(path, WriteOptions::default()).map_err(|e| why(&e))?;
    if no_place.is_empty() { Ok(()) } else { Err(format!("this kind of file has no place for a {}", no_place.join(" or "))) }
}

pub fn is_audio(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO.iter().any(|a| a.eq_ignore_ascii_case(e)))
}

/// What a running scan reports.
pub enum Found {
    Tracks(Vec<Track>),
    /// The scan finished: how many files it looked at.
    Done(usize),
}

/// A file's last change, in Unix milliseconds, as [`read_track`] records it.
fn modified(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64)
}

/// Walks `roots` (folders or single files) on a worker, sending tracks in batches and calling
/// `wake` after each. Files in `known` are skipped unless their modification time differs from
/// the one remembered, so tags changed while the app was closed are read again. Files in `skip`
/// are left alone.
pub fn scan(roots: Vec<PathBuf>, known: HashMap<PathBuf, Option<u64>>, skip: HashSet<PathBuf>, wake: rune::Waker) -> Receiver<Found> {
    let (tx, rx) = channel();
    let _ = std::thread::Builder::new().name("stereo-scan".into()).spawn(move || {
        let mut batch = Vec::new();
        let mut seen = 0;
        let files = roots.into_iter().flat_map(|r| walkdir::WalkDir::new(r).follow_links(true).into_iter().filter_map(Result::ok));
        for entry in files {
            let p = entry.path();
            if !entry.file_type().is_file() || !is_audio(p) || skip.contains(p) {
                continue;
            }
            if let Some(was) = known.get(p)
                && *was == modified(p)
            {
                continue;
            }
            seen += 1;
            if let Some(t) = read_track(p) {
                batch.push(t);
            }
            if batch.len() >= 200 {
                if tx.send(Found::Tracks(std::mem::take(&mut batch))).is_err() {
                    return;
                }
                wake();
            }
        }
        if !batch.is_empty() {
            let _ = tx.send(Found::Tracks(batch));
        }
        let _ = tx.send(Found::Done(seen));
        wake();
    });
    rx
}

/// `library.json` in the platform's data folder, or `$STEREO_LIBRARY`.
pub fn path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("STEREO_LIBRARY") {
        return Some(PathBuf::from(p));
    }
    rune::dirs::AppDirs::new("stereo").map(|d| d.data().join("library.json"))
}

pub fn load(path: &Path) -> Library {
    // An unreadable file is kept aside rather than overwritten by the next save.
    let unreadable = |e: &dyn std::fmt::Display| {
        eprintln!("stereo: couldn't read {}: {e}", path.display());
        let _ = std::fs::rename(path, path.with_extension("json.bad"));
        Library::default()
    };
    let mut lib: Library = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| unreadable(&e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Library::default(),
        Err(e) => unreadable(&e),
    };
    if lib.tags_read < TAGS_READ {
        lib.tags_read = TAGS_READ;
        // A file with no known time is read again by the next scan.
        for t in &mut lib.tracks {
            t.modified = None;
        }
    }
    lib.reindex();
    lib
}

/// The user's music folder: `XDG_MUSIC_DIR` from `user-dirs.dirs`, else `~/Music`.
pub fn music_dir() -> Option<PathBuf> {
    let home = rune::dirs::home()?;
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    if let Ok(dirs) = std::fs::read_to_string(config.join("user-dirs.dirs")) {
        for line in dirs.lines() {
            if let Some(v) = line.strip_prefix("XDG_MUSIC_DIR=") {
                let v = v.trim().trim_matches('"').replace("$HOME", &home.to_string_lossy());
                let p = PathBuf::from(v);
                if p.is_dir() {
                    return Some(p);
                }
            }
        }
    }
    Some(home.join("Music")).filter(|p| p.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str) -> Track {
        Track { path: path.into(), title: path.into(), ..Track::default() }
    }

    #[test]
    fn adding_skips_files_already_there_and_ids_stay_unique() {
        let mut lib = Library::default();
        let a = lib.add(track("/m/a.mp3")).unwrap();
        let b = lib.add(track("/m/b.mp3")).unwrap();
        assert_ne!(a, b);
        assert!(lib.add(track("/m/a.mp3")).is_none());
        let p = lib.new_playlist("mix", vec![a, b]);
        assert!(p != a && p != b);
        assert_eq!(lib.get(b).unwrap().title, "/m/b.mp3");
    }

    #[test]
    fn removing_a_track_takes_it_out_of_playlists() {
        let mut lib = Library::default();
        let a = lib.add(track("/m/a.mp3")).unwrap();
        let b = lib.add(track("/m/b.mp3")).unwrap();
        let p = lib.new_playlist("mix", vec![a, b, a]);
        lib.remove(&HashSet::from([a]));
        assert!(lib.get(a).is_none());
        assert_eq!(lib.get(b).map(|t| t.id), Some(b));
        assert_eq!(lib.playlist(p).unwrap().tracks, vec![b]);
        assert!(!lib.contains_path(Path::new("/m/a.mp3")));
    }

    #[test]
    fn untitled_playlists_number_themselves() {
        let mut lib = Library::default();
        assert_eq!(lib.untitled(), "untitled playlist");
        lib.new_playlist("untitled playlist", vec![]);
        assert_eq!(lib.untitled(), "untitled playlist 2");
    }

    #[test]
    fn a_saved_library_loads_back_with_its_lookups() {
        let mut lib = Library::default();
        let a = lib.add(track("/m/a.mp3")).unwrap();
        let json = serde_json::to_vec(&lib).unwrap();
        let mut back: Library = serde_json::from_slice(&json).unwrap();
        back.reindex();
        assert!(back.get(a).is_some());
        assert!(back.add(track("/m/a.mp3")).is_none());
        assert!(back.add(track("/m/c.mp3")).unwrap() > a);
    }

    #[test]
    fn folders_nest_into_the_outermost() {
        let mut lib = Library::default();
        lib.remember_folder(Path::new("/m/rock"));
        lib.remember_folder(Path::new("/m"));
        lib.remember_folder(Path::new("/m/jazz"));
        assert_eq!(lib.folders, vec![PathBuf::from("/m")]);
    }

    #[test]
    fn clearing_a_name_falls_back_to_the_file_stem() {
        let mut t = track("/m/Some Song.mp3");
        let edit = TagEdit { title: Some(String::new()), ..TagEdit::default() };
        edit.apply(&mut t);
        assert_eq!(t.title, "Some Song");
    }

    #[test]
    fn tags_a_file_cant_hold_are_told_and_the_rest_saved() {
        let dir = std::env::temp_dir().join(format!("stereo-place-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.wav");
        crate::audio::tests::tone(&file);
        let s = |v: &str| Some(v.to_string());
        let e = TagEdit { composer: s("C"), performer: s("P"), ..TagEdit::default() };
        assert_eq!(write_tags(&file, &e), Err("this kind of file has no place for a performer".into()));
        assert_eq!(read_track(&file).unwrap().composer, "C");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ratings_drift_with_plays_and_skips() {
        let mut t = track("/m/a.mp3");
        t.nudge_rating(true);
        assert_eq!(t.rating, 4);
        for _ in 0..4 {
            t.nudge_rating(true);
        }
        assert_eq!(t.rating, 5);
        for _ in 0..12 {
            t.nudge_rating(false);
        }
        assert_eq!(t.rating, 1);
        t.nudge_rating(true);
        t.rate(3);
        assert_eq!((t.rating, t.score), (3, None));
    }

    #[test]
    fn songs_follow_their_file_or_folder_when_it_moves() {
        let mut lib = Library::default();
        let a = lib.add(track("/m/x/a.mp3")).unwrap();
        let b = lib.add(track("/m/xy/b.mp3")).unwrap();
        assert_eq!(lib.relocate(Path::new("/m/x"), Path::new("/m/z")), 1);
        assert_eq!(lib.by_path(Path::new("/m/z/a.mp3")), Some(a));
        assert_eq!(lib.by_path(Path::new("/m/x/a.mp3")), None);
        assert_eq!(lib.relocate(Path::new("/m/xy/b.mp3"), Path::new("/m/c.mp3")), 1);
        assert_eq!(lib.by_path(Path::new("/m/c.mp3")), Some(b));
        // Never onto a file another song has.
        assert_eq!(lib.relocate(Path::new("/m/c.mp3"), Path::new("/m/z/a.mp3")), 0);
    }

    #[test]
    fn scans_leave_out_files_the_user_removed() {
        let dir = std::env::temp_dir().join(format!("stereo-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a.wav", "b.wav"] {
            crate::audio::tests::tone(&dir.join(n));
        }
        let found = |skip: HashSet<PathBuf>| -> Vec<PathBuf> {
            scan(vec![dir.clone()], HashMap::new(), skip, std::sync::Arc::new(|| {}))
                .iter()
                .filter_map(|f| if let Found::Tracks(ts) = f { Some(ts) } else { None })
                .flatten()
                .map(|t| t.path)
                .collect()
        };
        assert_eq!(found(HashSet::new()).len(), 2);
        assert_eq!(found(HashSet::from([dir.join("a.wav")])), [dir.join("b.wav")]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn refreshing_tags_keeps_the_apps_own_facts() {
        let mut t = Track {
            id: 7,
            path: "/m/a.mp3".into(),
            title: "Old".into(),
            rating: 5,
            plays: 3,
            skips: 1,
            last_played: Some(9),
            added: 4,
            ..Track::default()
        };
        let fresh = Track {
            path: "/m/a.mp3".into(),
            title: "New".into(),
            artist: "Artist".into(),
            duration: 12.0,
            size: 34,
            modified: Some(56),
            ..Track::default()
        };
        t.take_tags_from(&fresh);
        assert_eq!((t.id, t.title.as_str(), t.artist.as_str()), (7, "New", "Artist"));
        assert_eq!((t.rating, t.plays, t.skips, t.last_played, t.added), (5, 3, 1, Some(9), 4));
        assert_eq!((t.duration, t.size, t.modified), (12.0, 34, Some(56)));
    }
}
