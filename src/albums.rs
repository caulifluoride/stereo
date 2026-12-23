//! Albums as a wall of covers: every album in the library (or that the search finds songs of),
//! by artist. Clicking one shows its songs in Music. Covers are read as they scroll into view,
//! made small on a worker, and only the ones seen lately are kept.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use rune::{El, GrowthSpec, Image, ScrollSpec, SurfaceFit, col, el, icon, row, text};
use rune_kit::{Kit, ScrollBar};

use crate::library::{Library, TrackId};
use crate::rows::View;
use crate::tags::fold;
use crate::{Job, State, icons};

/// A tile's cover, in points, and the pixels it's kept at.
const COVER: f32 = 150.0;
const PIXELS: u32 = 300;
const GAP: f32 = 18.0;
/// The most covers kept: a few screens of them, about a third of a megabyte each.
const KEPT: usize = 240;
/// How many a worker reads at a time, so they turn up as they're ready.
const BATCH: usize = 8;

#[derive(Debug, PartialEq, Clone)]
pub struct Album {
    pub title: String,
    pub artist: String,
    pub songs: usize,
    /// The file its cover is read from.
    path: PathBuf,
}

impl Album {
    fn key(&self) -> String {
        format!("{}\u{1f}{}", fold(&self.artist), fold(&self.title))
    }
}

/// The albums songs `ids` are on, in the order they come.
pub fn list(lib: &Library, ids: &[TrackId]) -> Vec<Album> {
    let mut out: Vec<Album> = Vec::new();
    let mut place: HashMap<String, usize> = HashMap::new();
    for t in ids.iter().filter_map(|&id| lib.get(id)).filter(|t| !t.album.is_empty()) {
        let a = Album { title: t.album.clone(), artist: t.album_artist_or_artist().to_string(), songs: 0, path: t.path.clone() };
        let i = *place.entry(a.key()).or_insert_with(|| {
            out.push(a);
            out.len() - 1
        });
        out[i].songs += 1;
    }
    out
}

/// A cover made small: its width, height and pixels.
pub type Thumb = (u32, u32, Vec<u8>);

#[derive(Default)]
pub struct Covers {
    /// Each cover read, or None for an album without one.
    images: HashMap<String, Option<Image>>,
    /// The covers kept, oldest first.
    order: VecDeque<String>,
    /// Covers tiles asked for as they were drawn.
    wanted: RefCell<Vec<(String, PathBuf, String, String)>>,
    asked: RefCell<HashSet<String>>,
    busy: bool,
}

impl Covers {
    /// Forgets every cover, as after artwork changed.
    pub fn forget(&mut self) {
        let busy = self.busy;
        *self = Covers { busy, ..Covers::default() };
    }

    pub fn arrived(&mut self, cache: Option<&rune::ImageCache>, found: Vec<(String, Option<Thumb>)>) {
        self.busy = false;
        for (key, thumb) in found {
            self.asked.borrow_mut().remove(&key);
            let image = cache.zip(thumb).map(|(c, (w, h, px))| c.rgba(w, h, px));
            if self.images.insert(key.clone(), image).is_none() {
                self.order.push_back(key);
            }
        }
        while self.order.len() > KEPT {
            if let Some(old) = self.order.pop_front() {
                self.images.remove(&old);
            }
        }
    }
}

/// Reads and shrinks a cover.
fn thumb(bytes: &[u8]) -> Option<Thumb> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    // Artwork comes from files off the internet; one that claims to be enormous isn't tried.
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let small = reader.decode().ok()?.thumbnail(PIXELS, PIXELS).into_rgba8();
    Some((small.width(), small.height(), small.into_raw()))
}

/// Sends the covers tiles asked for to a worker, the latest asked for first.
pub fn fetch(s: &mut State) {
    if s.covers.busy {
        return;
    }
    let batch: Vec<_> = {
        let mut w = s.covers.wanted.borrow_mut();
        let from = w.len().saturating_sub(BATCH);
        w.split_off(from)
    };
    let (Some(wake), jobs) = (s.waker.clone(), s.jobs.clone()) else { return };
    if batch.is_empty() {
        return;
    }
    s.covers.busy = true;
    let painted = !s.live;
    let _ = rune::task::spawn("stereo-covers", move || {
        let found = batch.into_iter().map(|(key, path, artist, album)| {
            if painted {
                return (key, Some(crate::art::paint(&album)));
            }
            let bytes = crate::library::read_art(&path).or_else(|| crate::art::cached_cover(&artist, &album));
            (key, bytes.and_then(|b| thumb(&b)))
        }).collect();
        let _ = jobs.send(Job::Covers(found));
        wake();
    });
}

/// Shows only the songs on an album by an artist, in Music.
pub fn show_album(s: &mut State, album: &str, artist: &str) {
    let by = quoted(artist);
    show(s, if artist.is_empty() { format!("album = {}", quoted(album)) } else { format!("&(album = {}, |(albumartist = {by}, artist = {by}))", quoted(album)) });
}

pub fn show_artist(s: &mut State, artist: &str) {
    let by = quoted(artist);
    show(s, format!("|(artist = {by}, albumartist = {by})"));
}

fn show(s: &mut State, query: String) {
    s.menu = None;
    s.search = rune::TextEdit::new(query);
    s.browser.clear();
    s.select_view(View::Music);
    s.refresh();
}

/// `text` as a search takes it whole.
pub fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn tile(s: &State, k: &Kit, a: &Album) -> El {
    let key = a.key();
    let cover = el().key("cover").size(COVER, COVER).radius(5.0).center().fill(k.c.layer_02).border(1.0, k.c.border_weak);
    let cover = match s.covers.images.get(&key) {
        Some(Some(img)) => cover.pixels_fit(img.pixels(), SurfaceFit::Fit),
        Some(None) => cover.child(icon(&icons::NOTE, 40.0).color(k.c.icon_faint)),
        None => {
            if s.covers.asked.borrow_mut().insert(key.clone()) {
                s.covers.wanted.borrow_mut().push((key.clone(), a.path.clone(), a.artist.clone(), a.title.clone()));
                if let Some(wake) = &s.waker {
                    wake();
                }
            }
            cover
        }
    };
    let (title, artist) = (a.title.clone(), a.artist.clone());
    let songs = if a.songs == 1 { "1 song".to_string() } else { format!("{} songs", a.songs) };
    col().key(key).w(COVER).gap(2.0)
        .role("button").label(format!("{title}, {artist}, {songs}")).help(format!("{title}\n{artist}\n{songs}"))
        .child(cover)
        .child(text(a.title.clone()).font(k.ty.small_medium).color(k.c.text_base).truncate().pt(4.0))
        .child(text(a.artist.clone()).font(k.ty.caption()).color(k.c.text_muted).truncate())
        .on_press(move |s: &mut State| show_album(s, &title, &artist))
}

pub fn view(s: &State, k: &Kit) -> El {
    let across = (((s.main_w.get() - GAP) / (COVER + GAP)).floor() as usize).max(1);
    let kit = k.clone();
    let rows = s.albums.len().div_ceil(across);
    let tall = COVER + 40.0 + GAP;
    let wall = col().key("album-rows").w_full().growth(GrowthSpec::default()).virtual_rows(rows, tall,
        move |s: &State, i| format!("{across}-{}", s.albums.get(i * across).map(Album::key).unwrap_or_default()).into(),
        move |s: &State, i| {
            let mut r = row().w_full().gap(GAP).px(GAP).pt(GAP).items_start();
            for a in s.albums.iter().skip(i * across).take(across) {
                r = r.child(tile(s, &kit, a));
            }
            r
        });
    col().key("albums").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(wall).scroll_bar(k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Track;
    use crate::query::Search;
    use crate::tags::Ctx;

    #[test]
    fn albums_gather_their_songs() {
        let mut lib = Library::default();
        let mut add = |n: &str, artist: &str, album_artist: &str, album: &str| lib.add(Track { path: n.into(), title: n.into(), artist: artist.into(), album_artist: album_artist.into(), album: album.into(), ..Track::default() }).unwrap();
        let ids = [add("/1", "A", "", "Hits"), add("/2", "B", "", "Hits"), add("/3", "C", "Various", "Mix"), add("/4", "D", "Various", "MIX"), add("/5", "E", "", "")];
        let got: Vec<_> = list(&lib, &ids).into_iter().map(|a| (a.title, a.artist, a.songs)).collect();
        assert_eq!(got, [("Hits".into(), "A".into(), 1), ("Hits".into(), "B".into(), 1), ("Mix".into(), "Various".into(), 2)]);
    }

    #[test]
    fn quoted_names_find_themselves() {
        let mut lib = Library::default();
        let name = r#"Say "\o/", (100% | a, b) = c"#;
        lib.add(Track { path: "/1".into(), album: name.into(), ..Track::default() });
        let q = Search::new(&format!("&(album = {}, album = {})", quoted(name), quoted(name)));
        assert_eq!(q.hint, None);
        assert!(q.matches(&lib.tracks[0], &Ctx::new(&lib)));
    }

    #[test]
    fn covers_are_made_small_and_junk_is_no_cover() {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(900, 600, image::Rgb([200, 10, 10])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let (w, h, px) = thumb(&png).unwrap();
        assert_eq!((w, h, px.len()), (300, 200, 300 * 200 * 4));
        assert_eq!(px[..4], [200, 10, 10, 255]);
        assert!(thumb(b"not a picture").is_none());
    }
}
