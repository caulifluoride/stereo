//! A song's tags by name, for searches (`composer = bach`, `#(bpm > 120)`) and patterns
//! (`<tracknumber>. <title>`). The names are the ones Vorbis comments use, plus a few that
//! aren't stored in the file (its folder, its rating, the playlists it's in). A leading `~`,
//! which Quod Libet puts on those, is allowed and means nothing.

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::library::{Library, Track, TrackId, now};

/// What looking a tag up can need besides the song: the library's playlists, and the time.
pub struct Ctx<'a> {
    pub lib: &'a Library,
    /// Unix seconds.
    pub now: u64,
    playlists: OnceCell<HashMap<TrackId, Vec<&'a str>>>,
    saved: RefCell<HashMap<u64, Rc<HashSet<TrackId>>>>,
}

impl<'a> Ctx<'a> {
    pub fn new(lib: &'a Library) -> Ctx<'a> {
        Ctx { lib, now: now(), playlists: OnceCell::new(), saved: RefCell::default() }
    }

    /// The names of the playlists song `id` is in.
    fn playlists(&self, id: TrackId) -> &[&'a str] {
        self.playlists
            .get_or_init(|| {
                let mut m: HashMap<TrackId, Vec<&str>> = HashMap::new();
                for p in &self.lib.playlists {
                    for t in &p.tracks {
                        let names = m.entry(*t).or_default();
                        if names.last() != Some(&p.name.as_str()) {
                            names.push(&p.name);
                        }
                    }
                }
                m
            })
            .get(&id)
            .map_or(&[], Vec::as_slice)
    }

    /// The songs in the smart playlist called `name`. One that refers back to itself is empty
    /// where it does.
    pub fn saved(&self, name: &str) -> Rc<HashSet<TrackId>> {
        let name = fold(name.trim());
        let Some(list) = self.lib.smart.iter().find(|l| fold(l.name.trim()) == name) else { return Rc::default() };
        if let Some(s) = self.saved.borrow().get(&list.id) {
            return s.clone();
        }
        self.saved.borrow_mut().insert(list.id, Rc::default());
        let songs: Rc<HashSet<TrackId>> = Rc::new(list.pick_in(self).into_iter().collect());
        self.saved.borrow_mut().insert(list.id, songs.clone());
        songs
    }
}

/// `s` in lower case without accents, for comparing as people type: "Sigur Rós" as
/// "sigur ros".
pub fn fold(s: &str) -> String {
    if s.is_ascii() { s.to_ascii_lowercase() } else { strip_accents(s).to_lowercase() }
}

/// `s` without accents: "Björk" as "Bjork", "Mø" as "Mo".
pub fn strip_accents(s: &str) -> String {
    if s.is_ascii() {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    for c in s.nfd().filter(|c| !is_combining_mark(*c)) {
        // Letters Unicode doesn't take apart.
        match c {
            'ø' => out.push('o'),
            'Ø' => out.push('O'),
            'ł' => out.push('l'),
            'Ł' => out.push('L'),
            'đ' | 'ð' => out.push('d'),
            'Đ' | 'Ð' => out.push('D'),
            'ı' => out.push('i'),
            'æ' => out.push_str("ae"),
            'Æ' => out.push_str("AE"),
            'œ' => out.push_str("oe"),
            'Œ' => out.push_str("OE"),
            'ß' => out.push_str("ss"),
            'þ' => out.push_str("th"),
            'Þ' => out.push_str("Th"),
            '’' | '‘' => out.push('\''),
            _ => out.push(c),
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tag {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Composer,
    Performer,
    Conductor,
    Grouping,
    Comment,
    Date,
    TrackNumber,
    DiscNumber,
    Bpm,
    /// Everyone who had a hand in it.
    People,
    FileName,
    BaseName,
    DirName,
    Format,
    Length,
    Rating,
    Playlists,
}

/// Every tag there is, by its names: the first is the one shown.
const TAGS: &[(Tag, &[&str])] = &[
    (Tag::Title, &["title", "t", "name"]),
    (Tag::Artist, &["artist", "a"]),
    (Tag::Album, &["album", "b"]),
    (Tag::AlbumArtist, &["albumartist", "album artist"]),
    (Tag::Genre, &["genre"]),
    (Tag::Composer, &["composer"]),
    (Tag::Performer, &["performer", "performers"]),
    (Tag::Conductor, &["conductor"]),
    (Tag::Grouping, &["grouping"]),
    (Tag::Comment, &["comment"]),
    (Tag::Date, &["year", "date", "d"]),
    (Tag::TrackNumber, &["tracknumber", "track", "n"]),
    (Tag::DiscNumber, &["discnumber", "disc"]),
    (Tag::Bpm, &["bpm"]),
    (Tag::People, &["people"]),
    (Tag::FileName, &["filename", "path"]),
    (Tag::BaseName, &["basename"]),
    (Tag::DirName, &["dirname", "folder"]),
    (Tag::Format, &["format"]),
    (Tag::Length, &["length"]),
    (Tag::Rating, &["rating"]),
    (Tag::Playlists, &["playlists", "playlist"]),
];

fn find<T: Copy>(table: &[(T, &[&str])], name: &str) -> Option<T> {
    let name = name.trim().trim_start_matches(['~', '#']).to_lowercase();
    table.iter().find(|(_, names)| names.contains(&name.as_str())).map(|(t, _)| *t)
}

impl Tag {
    pub fn named(name: &str) -> Option<Tag> {
        find(TAGS, name)
    }

    /// The song's values for the tag; none if it has none.
    pub fn values<'t>(self, t: &'t Track, cx: &'t Ctx) -> Vec<Cow<'t, str>> {
        let one = |s: &'t str| if s.is_empty() { Vec::new() } else { vec![Cow::Borrowed(s)] };
        let num = |n: Option<u32>| n.map(|n| Cow::Owned(n.to_string())).into_iter().collect();
        match self {
            Tag::Title => one(&t.title),
            Tag::Artist => one(&t.artist),
            Tag::Album => one(&t.album),
            Tag::AlbumArtist => one(&t.album_artist),
            Tag::Genre => one(&t.genre),
            Tag::Composer => one(&t.composer),
            Tag::Performer => one(&t.performer),
            Tag::Conductor => one(&t.conductor),
            Tag::Grouping => one(&t.grouping),
            Tag::Comment => one(&t.comment),
            Tag::Date => num(t.year),
            Tag::TrackNumber => num(t.track_no),
            Tag::DiscNumber => num(t.disc_no),
            Tag::Bpm => t.bpm.map(|b| Cow::Owned(trim_number(f64::from(b)))).into_iter().collect(),
            Tag::People => {
                let mut out: Vec<Cow<str>> = Vec::new();
                for p in [&t.album_artist, &t.artist, &t.composer, &t.performer, &t.conductor] {
                    if !p.is_empty() && !out.iter().any(|o| *o == p.as_str()) {
                        out.push(Cow::Borrowed(p));
                    }
                }
                out
            }
            Tag::FileName => vec![t.path.to_string_lossy()],
            Tag::BaseName => t.path.file_name().map(|n| n.to_string_lossy()).into_iter().collect(),
            Tag::DirName => t.path.parent().map(|n| n.to_string_lossy()).into_iter().collect(),
            Tag::Format => t.path.extension().map(|e| Cow::Owned(e.to_string_lossy().to_uppercase())).into_iter().collect(),
            Tag::Length => vec![Cow::Owned(crate::lcd::clock(t.duration))],
            Tag::Rating if t.rating == 0 => Vec::new(),
            Tag::Rating => vec![Cow::Owned("★".repeat(usize::from(t.rating)))],
            Tag::Playlists => cx.playlists(t.id).iter().map(|n| Cow::Borrowed(*n)).collect(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NumTag {
    Track,
    Disc,
    Year,
    /// 0 to 5 stars.
    Rating,
    Plays,
    Skips,
    /// Seconds.
    Length,
    Bpm,
    /// Kilobits a second.
    Bitrate,
    SampleRate,
    BitDepth,
    Channels,
    /// Bytes.
    Size,
    Added,
    LastPlayed,
    LastStarted,
    Modified,
}

const NUM_TAGS: &[(NumTag, &[&str])] = &[
    (NumTag::Track, &["track", "tracknumber"]),
    (NumTag::Disc, &["disc", "discnumber"]),
    (NumTag::Year, &["year", "date"]),
    (NumTag::Rating, &["rating", "stars"]),
    (NumTag::Plays, &["playcount", "plays"]),
    (NumTag::Skips, &["skipcount", "skips"]),
    (NumTag::Length, &["length", "time"]),
    (NumTag::Bpm, &["bpm"]),
    (NumTag::Bitrate, &["bitrate"]),
    (NumTag::SampleRate, &["samplerate"]),
    (NumTag::BitDepth, &["bitdepth"]),
    (NumTag::Channels, &["channels"]),
    (NumTag::Size, &["filesize", "size"]),
    (NumTag::Added, &["added"]),
    (NumTag::LastPlayed, &["lastplayed"]),
    (NumTag::LastStarted, &["laststarted"]),
    (NumTag::Modified, &["mtime", "modified"]),
];

impl NumTag {
    pub fn named(name: &str) -> Option<NumTag> {
        find(NUM_TAGS, name)
    }

    /// A moment, compared by how long ago it was.
    pub fn is_time(self) -> bool {
        matches!(self, NumTag::Added | NumTag::LastPlayed | NumTag::LastStarted | NumTag::Modified)
    }

    /// The song's number for the tag, or None if it has none. Moments are Unix seconds, 0 for
    /// one that never came.
    pub fn value(self, t: &Track) -> Option<f64> {
        let moment = |v: Option<u64>| Some(v.unwrap_or(0) as f64);
        match self {
            NumTag::Track => t.track_no.map(f64::from),
            NumTag::Disc => t.disc_no.map(f64::from),
            NumTag::Year => t.year.map(f64::from),
            NumTag::Rating => Some(f64::from(t.rating)),
            NumTag::Plays => Some(f64::from(t.plays)),
            NumTag::Skips => Some(f64::from(t.skips)),
            NumTag::Length => Some(f64::from(t.duration).floor()),
            NumTag::Bpm => t.bpm.map(f64::from),
            NumTag::Bitrate => t.bitrate.map(f64::from),
            NumTag::SampleRate => t.sample_rate.map(f64::from),
            NumTag::BitDepth => t.bit_depth.map(f64::from),
            NumTag::Channels => t.channels.map(f64::from),
            NumTag::Size => Some(t.size as f64),
            NumTag::Added => moment(Some(t.added)),
            NumTag::LastPlayed => moment(t.last_played),
            NumTag::LastStarted => moment(t.last_started),
            NumTag::Modified => moment(t.modified.map(|m| m / 1000)),
        }
    }
}

/// "128" rather than "128.0"; "97.5" as it is.
pub fn trim_number(v: f64) -> String {
    if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.2}").trim_end_matches('0').to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_drops_case_and_accents() {
        assert_eq!(fold("Sigur RÓS"), "sigur ros");
        assert_eq!(fold("MØ & Æther"), "mo & aether");
        assert_eq!(fold("Straße"), "strasse");
        assert_eq!(strip_accents("Björk"), "Bjork");
    }

    #[test]
    fn tags_go_by_several_names() {
        assert_eq!(Tag::named("~People"), Some(Tag::People));
        assert_eq!(Tag::named(" artist "), Some(Tag::Artist));
        assert_eq!(Tag::named("nonsense"), None);
        assert_eq!(NumTag::named("~#playcount"), Some(NumTag::Plays));
    }

    #[test]
    fn a_song_knows_its_people_and_playlists() {
        let mut lib = Library::default();
        let id = lib.add(Track { path: "/m/a/s.flac".into(), artist: "A".into(), album_artist: "A".into(), composer: "C".into(), bpm: Some(97.5), ..Track::default() }).unwrap();
        lib.new_playlist("One", vec![id, id]);
        lib.new_playlist("Two", vec![id]);
        let cx = Ctx::new(&lib);
        let t = lib.get(id).unwrap();
        assert_eq!(Tag::People.values(t, &cx), ["A", "C"]);
        assert_eq!(Tag::Playlists.values(t, &cx), ["One", "Two"]);
        assert_eq!(Tag::Format.values(t, &cx), ["FLAC"]);
        assert_eq!(Tag::Bpm.values(t, &cx), ["97.5"]);
        assert!(Tag::Genre.values(t, &cx).is_empty());
    }
}
