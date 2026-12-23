//! Stereo: a music player in the spirit of iTunes 4 to 7, built with Rune. A library of
//! songs read from your music folders (and watched for new ones), a column browser by genre,
//! artist and album, playlists and smart playlists, star ratings and play counts, gapless
//! playback, crossfades, volume levelling and an equaliser, media keys, scrobbling, and Party
//! Shuffle: a list that keeps itself topped up with songs picked at random as each one
//! finishes.
//!
//! `cargo run` opens the window (and `cargo run -- ~/Music` adds a folder). `cargo run --
//! --snap out.png` renders it headless, with a sample library, unless `STEREO_LIBRARY` names
//! a library file to open.

#![deny(unsafe_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]

mod albums;
mod art;
mod audio;
#[cfg(windows)]
#[allow(unsafe_code)]
mod console;
mod commands;
mod control;
mod desktop;
mod dialogs;
mod dsp;
mod filesdialog;
mod filetools;
mod gains;
mod icons;
mod info;
mod keys;
mod library;
mod lists;
mod lcd;
mod lyrics;
mod lyricspane;
mod m3u;
mod menus;
mod mpris;
mod net;
mod opus;
mod party;
mod partyview;
mod pattern;
mod prefs;
mod query;
mod queue;
mod remote;
mod rows;
mod sample;
mod scrobble;
mod settings;
mod sidebar;
mod smart;
mod smartedit;
mod store;
mod tags;
mod watch;
mod widgets;

use std::cell::Cell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use rand::SeedableRng;
use rand::rngs::StdRng;
use rune::{App, AppSpec, Cx, El, Live, LiveText, TextEdit, Tx, Waker, col, oklch, row};
use rune_kit::{Kit, TableState};

use audio::{Engine, Event};
use control::{Now, Sleep};
use library::{Found, Library, TagEdit, Track, TrackId};
use party::Place;
use queue::Queue;
use rows::{Browser, View};
use settings::{Launch, Settings};
use store::Saver;

/// What a background job has to report, through [`State::jobs`].
pub enum Job {
    /// Which songs' files are gone, from a check of every file.
    Missing(HashSet<TrackId>),
    /// Tags were written: the songs whose files couldn't be, and why.
    TagsWritten(Vec<String>),
    /// Files changed on disk: their tags read again.
    TagsChanged(Vec<Track>),
    /// A Last.fm sign-in: the session key, or why not.
    LastFm(Result<String, String>),
    ScrobbleFailed(String),
    /// Files were renamed: from and to, and what couldn't be and why.
    Renamed(Vec<(PathBuf, PathBuf)>, Vec<String>),
    /// Songs were copied to a folder: how many, where, and what couldn't be and why.
    Copied(usize, PathBuf, Vec<String>),
    /// Loudness was measured: the songs that couldn't be, and why.
    Measured(Vec<String>),
    /// Albums' covers, made small.
    Covers(Vec<(String, Option<albums::Thumb>)>),
    /// A song's words, if it has any.
    Lyrics(TrackId, Option<lyrics::Lyrics>),
}

/// Loudness being measured on a worker.
pub struct Measuring {
    pub done: Arc<AtomicUsize>,
    pub total: usize,
    stop: Arc<AtomicBool>,
    /// How many were done when the status bar last said.
    shown: usize,
}

pub struct State {
    pub lib: Library,
    pub view: View,
    /// The track list's rows, in order, worked out by [`State::refresh`].
    pub rows: Vec<TrackId>,
    /// Each row's key in the table (see [`rows::keys`]).
    pub row_keys: Vec<String>,
    /// The albums the rows are on, in the Albums view.
    pub albums: Vec<albums::Album>,
    pub covers: albums::Covers,
    /// How wide the main pane was last laid out, for how many covers fit across it.
    pub main_w: Cell<f32>,
    /// The desktop was asked to keep the computer awake.
    awake: bool,
    pub party_rows: Vec<(party::Entry, Place)>,
    pub table: TableState,
    pub table_party: TableState,
    /// The column browser's lists'.
    pub table_panes: [TableState; rows::MOST_PANES],
    pub browser: Browser,
    pub search: TextEdit,
    /// What's wrong with a search meant as a query (see [`query::Search`]).
    pub search_hint: Option<String>,
    pub settings: Settings,
    pub now: Option<Now>,
    pub queue: Queue,
    /// Seconds into the song playing, as last read from the player.
    pub pos: f32,
    /// A drag on the scrubber: where it would seek to.
    pub scrubbing: Option<f32>,
    pub engine: Engine,
    pub token: u64,
    pub failures: u32,
    pub rng: StdRng,
    pub time_in: LiveText,
    pub time_left: LiveText,
    pub progress: Live<[f32; 4]>,
    /// The scrubber's width as last laid out, for placing its fill between frames.
    pub scrub_w: Cell<f32>,
    pub art: art::Art,
    pub menu: Option<menus::Menu>,
    pub dialog: Option<dialogs::Dialog>,
    pub renaming: Option<u64>,
    pub rename: TextEdit,
    /// The source section headers folded closed.
    pub closed: HashSet<&'static str>,
    pub notice: Option<String>,
    pub scan: Option<Receiver<Found>>,
    pub scanned: usize,
    pub waker: Option<Waker>,
    /// Songs to play before the rest of the list, outside Party Shuffle.
    pub up_next: Vec<TrackId>,
    /// The song the audio thread was told comes next, and its load token.
    pub preload: Option<(u64, TrackId)>,
    pub sleep: Option<Sleep>,
    /// Songs whose files are gone.
    pub missing: HashSet<TrackId>,
    /// A check for missing files is under way.
    pub checking: bool,
    /// Files to join a playlist, in order, once they've all been read into the library.
    pub pending_adds: Vec<(u64, Vec<PathBuf>)>,
    /// Folders and files waiting for the scan running now to finish.
    pub scan_next: Vec<PathBuf>,
    /// Changes on disk the folder watcher saw, held until things go quiet.
    pub watched: (watch::Changes, Option<Instant>),
    pub watch: Option<watch::Watch>,
    pub mpris: Option<mpris::Mpris>,
    pub scrobbler: scrobble::Scrobbler,
    pub jobs: Sender<Job>,
    jobs_rx: Receiver<Job>,
    /// The settings window's text fields.
    pub prefs: prefs::Fields,
    /// Get Info, while open.
    pub info: Option<info::Draft>,
    /// The smart playlist editor, while open.
    pub smart_edit: Option<smartedit::Draft>,
    /// Rename Files and its like, while open.
    pub files: Option<filesdialog::Draft>,
    /// Files are being renamed; the folder watcher's news waits, or songs would seem to come
    /// and go.
    pub moving: bool,
    pub measuring: Option<Measuring>,
    pub lyrics: lyricspane::Pane,
    pub remote: Option<remote::Remote>,
    /// A field for edits that arrive after the form they were for has closed.
    pub scratch: TextEdit,
    /// The last time the poll counted plays and checked the sleep timer.
    ticked: Option<Instant>,
    /// The last time the poll read the song's position.
    timed: Option<Instant>,
    saver: Option<Saver>,
    dirty: Option<Instant>,
    /// Whether the window is ours to play sound in (not a headless run).
    live: bool,
}

impl State {
    /// The library changed: save it a moment from now.
    pub fn changed(&mut self) {
        self.dirty.get_or_insert_with(Instant::now);
    }

    pub fn settings_changed(&self) {
        if self.live {
            self.settings.save();
        }
    }

    /// Works out the rows again after the library, source, search, browser or sort changed.
    pub fn refresh(&mut self) {
        let sort = self.table.sort().map(|(c, d)| (c.to_string(), d));
        let browse = self.view == View::Music && self.settings.browser;
        let extra = rows::Extra { sizes: self.settings.smart, up_next: &self.up_next, missing: Some(&self.missing) };
        self.rows = rows::compute(&self.lib, self.view, &self.search.text, sort.as_ref().map(|(c, d)| (c.as_str(), *d)), &mut self.browser, browse, &extra);
        self.row_keys = rows::keys(&self.rows);
        self.albums = if self.view == View::Albums { albums::list(&self.lib, &self.rows) } else { Vec::new() };
        self.search_hint = query::Search::new(&self.search.text).hint;
        // The browser lists show their choice, All when a choice fell away.
        let pick = |c: &Option<String>| c.as_ref().map_or_else(|| "all".to_string(), |v| format!("v{v}"));
        for (table, pane) in self.table_panes.iter_mut().zip(&self.browser.panes) {
            let id = pick(&pane.choice);
            if table.cursor() != Some(id.as_str()) {
                table.select(id);
            }
        }
        self.refresh_party();
    }

    pub fn refresh_party(&mut self) {
        self.party_rows = self.lib.party.rows();
    }

    pub fn select_view(&mut self, v: View) {
        if self.view == v {
            return;
        }
        self.view = v;
        self.table.clear_sort();
        self.table.clear_selection();
        self.renaming = None;
        self.menu = None;
        if v == View::Party && self.lib.party.upcoming.len() < self.lib.party.upcoming_len {
            self.party_fill();
        }
        self.refresh();
        self.request_art();
    }

    /// The tracks selected in the list showing, in list order.
    pub fn selected_tracks(&self) -> Vec<TrackId> {
        if self.view == View::Party {
            let sel: HashSet<&str> = self.table_party.selected().collect();
            return self.party_rows.iter().filter(|(e, _)| sel.contains(e.serial.to_string().as_str())).map(|(e, _)| e.track).collect();
        }
        self.selected_rows().into_iter().map(|i| self.rows[i]).collect()
    }

    /// The rows of the track list selected, by position.
    pub fn selected_rows(&self) -> Vec<usize> {
        (0..self.rows.len()).filter(|&i| self.table.is_selected(&self.row_keys[i])).collect()
    }

    /// The song whose artwork shows: the one selected, else the one playing.
    pub fn art_track(&self) -> Option<TrackId> {
        let selected = if self.view == View::Party {
            self.table_party.cursor().and_then(|c| c.parse().ok()).and_then(|s: u64| self.party_rows.iter().find(|(e, _)| e.serial == s)).map(|(e, _)| e.track)
        } else {
            self.table.cursor().and_then(rows::key_track).filter(|id| self.rows.contains(id))
        };
        selected.or(self.now.map(|n| n.track))
    }

    pub fn request_art(&mut self) {
        let t = self.art_track().and_then(|id| self.lib.get(id));
        self.art.show(t, self.settings.fetch_art);
    }

    /// Puts the time and the scrubber's fill on screen without rebuilding the view.
    pub fn publish_time(&self) {
        let (at, len) = match self.now {
            Some(n) => (self.scrubbing.unwrap_or(self.pos), n.duration),
            None => (0.0, 0.0),
        };
        self.time_in.set(lcd::clock(at));
        self.time_left.set(format!("-{}", lcd::clock((len - at).max(0.0))));
        let w = self.scrub_w.get();
        let frac = if len > 0.0 { (at / len).clamp(0.0, 1.0) } else { 0.0 };
        self.progress.set([0.0, 0.0, (w * frac).round(), lcd::SCRUB_H]);
    }

    /// Adds folders or files to the library, scanning them on a worker. A scan already
    /// running finishes first; these follow it.
    pub fn import(&mut self, paths: Vec<PathBuf>) {
        // Asked for by name, songs taken out before come back.
        self.lib.removed.retain(|r| !paths.iter().any(|p| r.starts_with(p)));
        let mut new_folder = false;
        for p in &paths {
            if p.is_dir() && !self.lib.folders.iter().any(|f| p.starts_with(f)) {
                self.lib.remember_folder(p);
                new_folder = true;
            }
        }
        if new_folder {
            self.restart_watch();
        }
        self.read_in(paths);
    }

    /// Looks through the library's folders for new and changed songs.
    pub fn rescan(&mut self) {
        self.read_in(self.lib.folders.clone());
    }

    /// Scans `paths` on a worker, after any scan already running. Songs taken out of the
    /// library stay out.
    fn read_in(&mut self, paths: Vec<PathBuf>) {
        let Some(wake) = self.waker.clone() else { return };
        if self.scan.is_some() {
            self.scan_next.extend(paths);
            return;
        }
        let known = self.lib.tracks.iter().map(|t| (t.path.clone(), t.modified)).collect();
        self.scanned = 0;
        self.scan = Some(library::scan(paths, known, self.lib.removed.clone(), wake));
        self.changed();
    }

    /// Adds `files` to playlist `id` in their order, reading in those not in the library yet.
    pub fn import_into(&mut self, id: u64, files: Vec<PathBuf>) {
        let new: Vec<PathBuf> = files.iter().filter(|f| !self.lib.contains_path(f)).cloned().collect();
        self.pending_adds.push((id, files));
        if new.is_empty() {
            self.join_pending(false);
        } else {
            self.import(new);
        }
    }

    /// Adds files read in for playlists to them: each playlist's once they're all in the
    /// library, or, with nothing left to read (`done`), those that are.
    fn join_pending(&mut self, done: bool) {
        for (id, files) in std::mem::take(&mut self.pending_adds) {
            let ids: Vec<TrackId> = files.iter().filter_map(|f| self.lib.by_path(f)).collect();
            if done || ids.len() == files.len() {
                menus::add_to_playlist(self, id, &ids);
            } else {
                self.pending_adds.push((id, files));
            }
        }
    }

    /// Reads `paths`' tags again on a worker; [`Job::TagsChanged`] answers.
    pub fn reload_tags(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let (Some(wake), jobs) = (self.waker.clone(), self.jobs.clone()) else { return };
        let _ = rune::task::spawn("stereo-reload-tags", move || {
            let fresh: Vec<Track> = paths.iter().filter_map(|p| library::read_track(p)).collect();
            let _ = jobs.send(Job::TagsChanged(fresh));
            wake();
        });
    }

    /// Watches the library's folders, or stops, as the setting and the folders say.
    pub fn restart_watch(&mut self) {
        self.watch = None;
        if !self.live || !self.settings.watch || self.lib.folders.is_empty() {
            return;
        }
        if let Some(w) = self.waker.clone() {
            self.watch = watch::Watch::start(&self.lib.folders, w);
        }
    }

    /// Checks every song's file on a worker; [`Job::Missing`] answers.
    pub fn find_missing(&mut self) {
        let (Some(wake), false) = (self.waker.clone(), self.checking) else { return };
        self.checking = true;
        let files: Vec<(TrackId, PathBuf)> = self.lib.tracks.iter().map(|t| (t.id, t.path.clone())).collect();
        let jobs = self.jobs.clone();
        let _ = rune::task::spawn("stereo-missing", move || {
            let gone = files.into_iter().filter(|(_, p)| !p.exists()).map(|(id, _)| id).collect();
            let _ = jobs.send(Job::Missing(gone));
            wake();
        });
    }

    /// Takes in what the folder watcher saw, once nothing has changed for a moment.
    fn take_watched(&mut self, changes: watch::Changes) {
        if !changes.is_empty() {
            self.watched.0.added.extend(changes.added);
            self.watched.0.removed.extend(changes.removed);
            self.watched.0.moved.extend(changes.moved);
            self.watched.1 = Some(Instant::now());
        }
    }

    fn settle_watched(&mut self) -> bool {
        let Some(at) = self.watched.1 else { return false };
        if self.moving || at.elapsed() < Duration::from_secs(2) {
            return false;
        }
        let watch::Changes { added, removed, moved } = std::mem::take(&mut self.watched.0);
        self.watched.1 = None;
        let mut changed = false;
        // Songs follow files that were renamed or moved.
        for (from, to) in &moved {
            if !from.exists() && (to.is_dir() || library::is_audio(to) && to.exists()) && self.lib.relocate(from, to) > 0 {
                changed = true;
                self.changed();
            }
        }
        // Songs whose files went away are missing until they come back.
        for p in &removed {
            for t in self.lib.tracks.iter().filter(|t| t.path.starts_with(p) && !t.path.exists()) {
                changed |= self.missing.insert(t.id);
            }
        }
        let back: Vec<TrackId> = self.missing.iter().copied().filter(|&id| self.lib.get(id).is_some_and(|t| t.path.exists())).collect();
        for id in back {
            changed |= self.missing.remove(&id);
        }
        let mut new: Vec<PathBuf> = Vec::new();
        let mut reload: Vec<PathBuf> = Vec::new();
        for p in added {
            if !p.exists() || !(p.is_dir() || library::is_audio(&p)) {
                continue;
            }
            if self.lib.contains_path(&p) {
                // A known song whose file changed: its tags may have been edited elsewhere.
                if p.is_file() {
                    reload.push(p);
                }
            } else {
                new.push(p);
            }
        }
        new.sort();
        new.dedup();
        reload.sort();
        reload.dedup();
        if !new.is_empty() {
            self.read_in(new);
        }
        if !reload.is_empty() {
            self.reload_tags(reload);
        }
        if changed {
            self.refresh();
        }
        changed
    }

    /// What the desktop's media controls show.
    fn media_snapshot(&self) -> mpris::Snapshot {
        let t = self.now.and_then(|n| self.lib.get(n.track));
        let repeat = match self.settings.repeat {
            queue::Repeat::Off => "None",
            queue::Repeat::All => "Playlist",
            queue::Repeat::One => "Track",
        };
        let status = match self.now {
            Some(n) if n.playing => "Playing",
            Some(_) => "Paused",
            None => "Stopped",
        };
        let art = t.filter(|t| self.art.for_path() == Some(t.path.as_path())).and(self.art.file.as_ref()).map(|p| desktop_uri(p));
        mpris::Snapshot {
            status,
            track: t.map_or(0, |t| t.id),
            title: t.map(|t| t.title.clone()).unwrap_or_default(),
            artist: t.map(|t| t.artist.clone()).unwrap_or_default(),
            album: t.map(|t| t.album.clone()).unwrap_or_default(),
            album_artist: t.map(|t| t.album_artist.clone()).unwrap_or_default(),
            track_no: t.and_then(|t| t.track_no),
            length: t.map_or(0.0, |t| t.duration),
            art,
            volume: self.settings.volume,
            shuffle: self.settings.shuffle,
            loop_status: repeat,
            can_next: self.now.is_some(),
            can_prev: self.now.is_some(),
        }
    }

    fn media_command(&mut self, c: mpris::MediaCmd) {
        use mpris::MediaCmd as M;
        match c {
            M::PlayPause => self.play_pause(),
            M::Play if !self.now.is_some_and(|n| n.playing) => self.play_pause(),
            M::Pause if self.now.is_some_and(|n| n.playing) => self.play_pause(),
            M::Play | M::Pause => {}
            M::Stop => self.stop(),
            M::Next => self.next(false),
            M::Prev => self.prev(),
            // Past the end is the next song, as the MPRIS spec has it; a position past it is
            // out of range and ignored.
            M::Seek(d) if self.now.is_some_and(|n| n.duration > 0.0 && self.pos + d > n.duration) => self.next(false),
            M::Seek(d) => self.seek(self.pos + d),
            M::SetPosition(at) if self.now.is_some_and(|n| at > n.duration) => {}
            M::SetPosition(at) => self.seek(at),
            M::Volume(v) => self.set_volume(v),
            M::Shuffle(on) => {
                if on != self.settings.shuffle {
                    self.toggle_shuffle();
                }
            }
            M::Loop(l) => {
                self.set_repeat(match l {
                    "Track" => queue::Repeat::One,
                    "Playlist" => queue::Repeat::All,
                    _ => queue::Repeat::Off,
                });
            }
        }
        if matches!(c, M::Seek(_) | M::SetPosition(_))
            && let Some(m) = &self.mpris
        {
            m.seeked(self.pos);
        }
    }

    fn job(&mut self, j: Job) {
        match j {
            Job::Missing(gone) => {
                self.checking = false;
                self.missing = gone;
                if self.missing.is_empty() {
                    self.notice = Some("No missing files: every song's file is where it was.".into());
                    if self.view == View::Missing {
                        self.select_view(View::Music);
                    }
                } else {
                    self.select_view(View::Missing);
                }
                self.refresh();
            }
            Job::TagsWritten(failed) => {
                if let Some(first) = failed.first() {
                    let more = if failed.len() > 1 { format!(" (and {} more)", failed.len() - 1) } else { String::new() };
                    let message = format!("Couldn't save tags: {first}{more}");
                    self.notice = Some(message.clone());
                    // A failed save must not be silent: while a song plays the LCD shows the
                    // song, not the notice, so show it in a dialog to be read and dismissed.
                    if self.dialog.is_none() {
                        self.dialog = Some(dialogs::Dialog::Notice(format!(
                            "{message}\n\nWhat couldn't be saved changed in the library only. If the files should take it, check that they're writable and not open in another program."
                        )));
                    }
                }
                self.art.forget();
                    self.covers.forget();
                self.request_art();
            }
            Job::TagsChanged(fresh) => {
                let mut updated = false;
                for t in fresh {
                    if let Some(id) = self.lib.by_path(&t.path)
                        && let Some(old) = self.lib.get_mut(id)
                    {
                        old.take_tags_from(&t);
                        updated = true;
                        if let Some(n) = &mut self.now
                            && n.track == id
                        {
                            n.duration = t.duration;
                        }
                    }
                }
                if updated {
                    self.changed();
                    self.refresh();
                    self.art.forget();
                    self.covers.forget();
                    self.request_art();
                }
            }
            Job::LastFm(answer) => match answer {
                Ok(session) => {
                    self.settings.lastfm.session = Some(session);
                    self.settings.lastfm.user = self.prefs.lastfm_user.text.trim().to_string();
                    self.prefs.lastfm_password = TextEdit::new("");
                    self.prefs.status = Some("Signed in to Last.fm.".into());
                    self.settings_changed();
                }
                Err(e) => self.prefs.status = Some(format!("Couldn't sign in to Last.fm: {e}")),
            },
            Job::Renamed(done, failed) => {
                self.moving = false;
                for (from, to) in &done {
                    self.lib.relocate(from, to);
                }
                self.changed();
                self.refresh();
                // The song sent ahead to the player may have moved.
                self.preload = None;
                self.sync_preload();
                self.notice = Some(format!("Renamed {} {}.", done.len(), if done.len() == 1 { "file" } else { "files" }));
                self.tell_failures("Couldn't rename", &failed);
            }
            Job::Copied(n, dir, failed) => {
                self.notice = Some(format!("Copied {n} {} to {}.", if n == 1 { "song" } else { "songs" }, dir.display()));
                self.tell_failures("Couldn't copy", &failed);
            }
            Job::Measured(failed) => {
                let n = self.measuring.take().map_or(0, |m| m.done.load(Ordering::Relaxed)).saturating_sub(failed.len());
                self.notice = Some(format!("Measured {n} {}.", if n == 1 { "song" } else { "songs" }));
                self.tell_failures("Couldn't measure", &failed);
            }
            Job::Covers(found) => self.covers.arrived(self.art.cache(), found),
            Job::Lyrics(id, words) => lyricspane::arrived(self, id, words),
            Job::ScrobbleFailed(e) => self.prefs.status = Some(format!("Not every scrobble was sent ({e}).")),
        }
    }

    /// Shows what a job over many files couldn't do, in a window to read it in.
    fn tell_failures(&mut self, what: &str, failed: &[String]) {
        if failed.is_empty() {
            return;
        }
        const MOST: usize = 50;
        let mut message = format!("{what} {}:\n\n{}", if failed.len() == 1 { "one file".into() } else { format!("{} files", failed.len()) }, failed[..failed.len().min(MOST)].join("\n"));
        if failed.len() > MOST {
            message.push_str(&format!("\n…and {} more", failed.len() - MOST));
        }
        if self.dialog.is_none() {
            self.dialog = Some(dialogs::Dialog::Notice(message));
        } else {
            self.notice = Some(message);
        }
    }

    /// Changes songs' tags in the library now, and in their files on a worker.
    pub fn write_edits(&mut self, edits: Vec<(TrackId, TagEdit)>) {
        let mut files = Vec::new();
        for (id, e) in edits {
            if let Some(t) = self.lib.get_mut(id) {
                e.apply(t);
                files.push((t.path.clone(), e));
            }
        }
        self.changed();
        self.refresh();
        let (Some(wake), jobs) = (self.waker.clone(), self.jobs.clone()) else { return };
        let _ = rune::task::spawn("stereo-tags", move || {
            let failed: Vec<String> = files.iter().filter_map(|(p, e)| library::write_tags(p, e).err().map(|why| format!("{}: {why}", p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()))).collect();
            let _ = jobs.send(Job::TagsWritten(failed));
            wake();
        });
    }

    /// Measures songs' loudness and writes it into their files, on a worker.
    pub fn measure(&mut self, ids: &[TrackId]) {
        let (Some(wake), None) = (self.waker.clone(), &self.measuring) else { return };
        let mut albums: std::collections::BTreeMap<(String, String), Vec<PathBuf>> = Default::default();
        let mut groups = Vec::new();
        let mut seen = HashSet::new();
        for t in ids.iter().filter(|id| seen.insert(**id)).filter_map(|&id| self.lib.get(id)).filter(|t| !self.missing.contains(&t.id)) {
            if t.album.is_empty() {
                groups.push((false, vec![t.path.clone()]));
            } else {
                albums.entry((t.album_artist_or_artist().to_string(), t.album.clone())).or_default().push(t.path.clone());
            }
        }
        groups.extend(albums.into_values().map(|files| (true, files)));
        let total = groups.iter().map(|(_, f)| f.len()).sum();
        if total == 0 {
            return;
        }
        let (done, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        self.measuring = Some(Measuring { done: done.clone(), total, stop: stop.clone(), shown: 0 });
        let jobs = self.jobs.clone();
        let started = rune::task::spawn("stereo-loudness", move || {
            let _ = jobs.send(Job::Measured(gains::run(groups, &done, &stop)));
            wake();
        });
        if started.is_err() {
            self.measuring = None;
        }
    }

    /// Stops measuring after the song under way; albums already done keep their tags.
    pub fn stop_measuring(&mut self) {
        if let Some(m) = &self.measuring {
            m.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn toggle_lyrics(&mut self) {
        self.settings.lyrics = !self.settings.lyrics;
        self.lyrics = lyricspane::Pane::default();
        self.settings_changed();
    }

    /// Does what a command from the terminal asks, and says what it prints.
    fn remote_command(&mut self, c: remote::Cmd) -> Result<String, String> {
        use remote::Cmd as C;
        let found = |s: &State, q: &str| -> Result<Vec<TrackId>, String> {
            let search = query::Search::new(q);
            if let Some(hint) = search.hint {
                return Err(hint);
            }
            let cx = tags::Ctx::new(&s.lib);
            let mut ts: Vec<&Track> = s.lib.tracks.iter().filter(|t| search.matches(t, &cx)).collect();
            ts.sort_by(|a, b| rows::default_order(a, b));
            Ok(ts.into_iter().map(|t| t.id).collect())
        };
        match c {
            C::PlayPause => self.media_command(mpris::MediaCmd::PlayPause),
            C::Play => self.media_command(mpris::MediaCmd::Play),
            C::Pause => self.media_command(mpris::MediaCmd::Pause),
            C::Stop => self.media_command(mpris::MediaCmd::Stop),
            C::Next => self.media_command(mpris::MediaCmd::Next),
            C::Previous => self.media_command(mpris::MediaCmd::Prev),
            C::Volume(v, by) => self.set_volume(if by { self.settings.volume + v } else { v }),
            C::Seek(v, true) => self.media_command(mpris::MediaCmd::Seek(v)),
            C::Seek(v, false) => self.media_command(mpris::MediaCmd::SetPosition(v)),
            C::Shuffle(on) => {
                if on != Some(self.settings.shuffle) {
                    self.toggle_shuffle();
                }
            }
            C::Repeat(r) => self.set_repeat(r),
            C::Rate(n) => {
                let id = self.now.ok_or("nothing is playing")?.track;
                lists::rate(self, id, n);
            }
            C::Status => {
                let state = match self.now {
                    Some(n) if n.playing => "playing",
                    Some(_) => "paused",
                    None => "stopped",
                };
                let repeat = match self.settings.repeat {
                    queue::Repeat::Off => "off",
                    queue::Repeat::All => "all",
                    queue::Repeat::One => "one",
                };
                let shuffle = if self.settings.shuffle { "on" } else { "off" };
                let time = self.now.map(|n| format!(" {}/{}", lcd::clock(self.pos), lcd::clock(n.duration))).unwrap_or_default();
                return Ok(format!("{state} volume {:.0} shuffle {shuffle} repeat {repeat}{time}\n", self.settings.volume * 100.0));
            }
            C::PrintPlaying(p) => {
                let p = pattern::Pattern::new(&p)?;
                let t = self.now.and_then(|n| self.lib.get(n.track)).ok_or("nothing is playing")?;
                return Ok(p.show(t, &tags::Ctx::new(&self.lib)) + "\n");
            }
            C::Query(q) => {
                self.search = TextEdit::new(q);
                self.select_view(View::Music);
                self.refresh();
            }
            C::PrintQuery(q) => {
                return Ok(found(self, &q)?.into_iter().filter_map(|id| self.lib.get(id)).map(|t| format!("{}\n", t.path.display())).collect());
            }
            C::Enqueue(q) => {
                let ids = found(self, &q)?;
                self.add_up_next(&ids);
                return Ok(format!("{} songs added to Up Next\n", ids.len()));
            }
        }
        Ok(String::new())
    }

    pub fn remove_tracks(&mut self, ids: &HashSet<TrackId>) {
        if self.now.is_some_and(|n| ids.contains(&n.track)) {
            self.stop();
        }
        let gone: Vec<PathBuf> = ids.iter().filter(|id| !self.missing.contains(id)).filter_map(|&id| self.lib.get(id)).map(|t| t.path.clone()).collect();
        self.lib.remove(ids);
        // The files are still there; the next scan would bring them straight back.
        self.lib.removed.extend(gone);
        self.queue.retain(|t| !ids.contains(&t));
        self.up_next.retain(|t| !ids.contains(t));
        self.missing.retain(|t| !ids.contains(t));
        self.table.clear_selection();
        self.changed();
        self.refresh();
        self.sync_preload();
    }

    fn save_now(&mut self) {
        self.settings.resume = self.now.map(|n| settings::Resume { track: n.track, at: self.pos, party: n.party, counted: n.counted, scrobbled: n.scrobbled });
        self.lib.up_next = self.up_next.clone();
        if let Some(s) = &self.saver {
            s.save_now(&self.lib);
        }
        if self.live {
            self.settings.save_now();
        }
        self.dirty = None;
    }
}

/// A file's `file://` link for the media controls.
fn desktop_uri(p: &std::path::Path) -> String {
    #[cfg(target_os = "linux")]
    return desktop::file_uri(p);
    #[cfg(not(target_os = "linux"))]
    format!("file://{}", p.display())
}

fn init() -> State {
    let headless = rune::tooling::headless_run().is_some();
    let file = library::path().filter(|_| !headless || std::env::var_os("STEREO_LIBRARY").is_some());
    let mut lib = file.as_deref().map(library::load).unwrap_or_default();
    let sample = headless && file.is_none();
    if sample {
        lib = sample::library();
    }
    let settings = if headless { Settings::default() } else { Settings::load() };
    let up_next = lib.up_next.iter().copied().filter(|&id| lib.get(id).is_some()).collect();
    let (jobs, jobs_rx) = channel();
    let mut s = State {
        lib,
        view: View::Music,
        rows: Vec::new(),
        row_keys: Vec::new(),
        albums: Vec::new(),
        covers: albums::Covers::default(),
        main_w: Cell::new(970.0),
        awake: false,
        party_rows: Vec::new(),
        table: TableState::new().key("tracks").multi_select(true),
        table_party: TableState::new().key("party").multi_select(true),
        table_panes: std::array::from_fn(|i| TableState::new().key(format!("pane-{i}"))),
        browser: Browser::new(&settings.panes),
        search: TextEdit::new(""),
        search_hint: None,
        settings,
        now: None,
        queue: Queue::default(),
        pos: 0.0,
        scrubbing: None,
        engine: Engine::silent(),
        token: 0,
        failures: 0,
        rng: if headless { StdRng::seed_from_u64(7) } else { rand::make_rng() },
        time_in: LiveText::new("0:00"),
        time_left: LiveText::new("-0:00"),
        progress: Live::new([0.0, 0.0, 0.0, lcd::SCRUB_H]),
        scrub_w: Cell::new(0.0),
        art: art::Art::default(),
        menu: None,
        dialog: None,
        renaming: None,
        rename: TextEdit::new(""),
        closed: HashSet::new(),
        notice: None,
        scan: None,
        scanned: 0,
        waker: None,
        up_next,
        preload: None,
        sleep: None,
        missing: HashSet::new(),
        checking: false,
        pending_adds: Vec::new(),
        scan_next: Vec::new(),
        watched: (watch::Changes::default(), None),
        watch: None,
        mpris: None,
        scrobbler: scrobble::Scrobbler::none(),
        jobs,
        jobs_rx,
        prefs: prefs::Fields::default(),
        info: None,
        smart_edit: None,
        files: None,
        moving: false,
        measuring: None,
        lyrics: lyricspane::Pane::default(),
        remote: None,
        scratch: TextEdit::new(""),
        ticked: None,
        timed: None,
        saver: file.map(Saver::new),
        dirty: None,
        live: !headless,
    };
    s.refresh();
    if sample {
        sample::play(&mut s);
    } else if let Some(r) = s.settings.resume
        && s.settings.on_launch != Launch::Nothing
        && s.lib.get(r.track).is_some()
    {
        // Back where it was, paused (and set playing in `setup`, if asked).
        s.start_queue(s.rows.iter().position(|&t| t == r.track).unwrap_or(0));
        s.now = Some(Now::new(r.track, 0, false, r.party, s.lib.get(r.track).map_or(0.0, |t| t.duration)));
        s.pos = r.at;
    }
    s
}

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker.clone());
    s.art.start(waker.clone(), s.live);
    s.request_art();
    if !s.live {
        return;
    }
    s.engine = Engine::start(waker.clone());
    s.engine.volume(s.settings.volume);
    s.apply_playback();
    s.scrobbler = scrobble::Scrobbler::start(&s.settings, s.jobs.clone(), waker.clone());
    s.mpris = mpris::Mpris::start(waker.clone());
    s.remote = remote::Remote::start(waker.clone());
    s.restart_watch();
    if let Some(n) = s.now {
        // The resumed song, loaded where it left off.
        s.load(n.track, n.party, s.settings.on_launch == Launch::Playing, s.pos);
        if let (Some(m), Some(r)) = (&mut s.now, s.settings.resume) {
            (m.counted, m.scrobbled, m.heard) = (r.counted, r.scrobbled, r.at);
        }
    }
    // Folders named on the command line, else new files in the folders scanned before, else
    // the music folder on a first run.
    let args: Vec<PathBuf> = rune::extra_args().iter().map(PathBuf::from).filter(|p| p.exists()).collect();
    if !args.is_empty() {
        s.import(args);
    } else if !s.lib.folders.is_empty() {
        s.rescan();
    } else if s.lib.tracks.is_empty()
        && let Some(m) = library::music_dir()
    {
        s.import(vec![m]);
    }
}

fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    for e in s.engine.take_news() {
        changed = true;
        match e {
            Event::NoDevice(why) => {
                eprintln!("stereo: no sound device: {why}");
                s.notice = Some(format!("No sound device: {why}"));
            }
            Event::Ended(t) => {
                s.failures = 0;
                s.ended(t);
            }
            Event::Advanced { from, to } => {
                s.failures = 0;
                s.advanced(from, to);
            }
            Event::Failed(t, why) => s.failed(t, why),
        }
    }
    let cmds = s.mpris.as_ref().map(|m| m.take()).unwrap_or_default();
    for c in cmds {
        s.media_command(c);
        changed = true;
    }
    let asked = s.remote.as_ref().map(|r| r.take()).unwrap_or_default();
    for r in asked {
        let answer = s.remote_command(r.cmd);
        let _ = r.answer.send(answer);
        changed = true;
    }
    while let Ok(j) = s.jobs_rx.try_recv() {
        s.job(j);
        changed = true;
    }
    if let Some(rx) = &s.scan {
        let mut added = false;
        let mut refreshed = false;
        let mut done = false;
        while let Ok(found) = rx.try_recv() {
            match found {
                Found::Tracks(ts) => {
                    s.scanned += ts.len();
                    for t in ts {
                        if let Some(id) = s.lib.by_path(&t.path) {
                            if let Some(old) = s.lib.get_mut(id) {
                                old.take_tags_from(&t);
                            }
                            refreshed = true;
                        } else {
                            added |= s.lib.add(t).is_some();
                        }
                    }
                }
                Found::Done(_) => done = true,
            }
        }
        if done {
            s.scan = None;
            s.join_pending(s.scan_next.is_empty());
            if !s.scan_next.is_empty() {
                let next = std::mem::take(&mut s.scan_next);
                s.read_in(next);
            }
        }
        if added || refreshed {
            s.changed();
            s.refresh();
            if let Some(n) = &mut s.now
                && let Some(t) = s.lib.get(n.track)
            {
                n.duration = t.duration;
            }
        }
        changed |= added || refreshed || done;
    }
    if let Some(w) = &s.watch {
        let c = w.take();
        s.take_watched(c);
    }
    if s.watched.1.is_some() {
        changed |= s.settle_watched();
        tx.wake_after(Duration::from_millis(500));
    }
    if s.live && s.now.is_some_and(|n| n.playing) {
        let since = s.timed.replace(Instant::now()).map_or(Duration::ZERO, |t| t.elapsed());
        s.read_position(since);
        s.publish_time();
        tx.wake_after(Duration::from_millis(250));
    } else {
        s.timed = None;
    }
    if s.ticked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
        s.ticked = Some(Instant::now());
        let before = s.now;
        s.tick();
        changed |= s.now != before;
    }
    changed |= lyricspane::follow(s, tx);
    albums::fetch(s);
    let awake = s.live && s.settings.awake && s.now.is_some_and(|n| n.playing);
    if awake != std::mem::replace(&mut s.awake, awake) {
        desktop::keep_awake(awake);
    }
    if let Some(m) = &mut s.measuring {
        let done = m.done.load(Ordering::Relaxed);
        changed |= done != std::mem::replace(&mut m.shown, done);
        tx.wake_after(Duration::from_millis(500));
    }
    if let Some(left) = s.sleep_left() {
        tx.wake_after(left.min(Duration::from_secs(30)));
    }
    if s.mpris.is_some() {
        let snap = s.media_snapshot();
        let pos = s.pos;
        if let Some(m) = &mut s.mpris {
            m.update(snap, pos);
        }
    }
    if changed {
        s.request_art();
    }
    if let Some(at) = s.dirty {
        let wait = Duration::from_secs(1).saturating_sub(at.elapsed());
        if wait.is_zero() {
            s.dirty = None;
            s.lib.up_next = s.up_next.clone();
            if let Some(saver) = &s.saver {
                saver.save(&s.lib);
            }
        } else {
            tx.wake_after(wait);
        }
    }
    changed | s.art.poll()
}

fn on_close(s: &mut State, _: &mut Tx) {
    s.save_now();
}

/// The kit, in the theme and accent colour chosen.
pub fn kit(s: &Settings, dark: bool) -> Kit {
    let mut k = Kit::neutral(dark);
    if let Some(h) = s.accent.hue() {
        let chroma = if s.accent == settings::Accent::Graphite { 0.02 } else { 0.16 };
        let c = oklch(if dark { 0.70 } else { 0.56 }, chroma, h);
        k.c.bg_accent = c;
        k.c.text_accent = c;
        k.c.icon_accent = c;
        k.c.border_focus = c;
        k.c.border_active = c;
    }
    k
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.settings.dark(cx.system_dark());
    cx.zoom(s.settings.text_size);
    let k = &kit(&s.settings, dark);
    if let Some([w, _]) = cx.layout_size("main") {
        s.main_w.set(w);
    }
    let mut layer = Vec::new();
    let top = lcd::bar(s, k, cx, &mut layer);
    let main = match s.view {
        View::Party => partyview::view(s, k, &mut layer),
        _ => lists::view(s, k),
    };
    let main = menus::wrap(s, k, main, &mut layer);
    let mut body = row().key("body").w_full().grow(1.0).min_h(0.0)
        .child(sidebar::view(s, k, &mut layer))
        .child(col().key("main").grow(1.0).min_w(0.0).h_full().fill(k.c.bg_base).child(main));
    if s.settings.lyrics {
        body = body.child(lyricspane::view(s, k));
    }
    dialogs::layer(s, k, &mut layer);
    let base = col().key("root").w_full().h_full().fill(k.c.page)
        .child(top)
        .child(body)
        .child(lists::status_bar(s, k))
        .on_drop_files(|s: &mut State, files, _| s.import(files.to_vec()));
    rune_kit::root(base, layer)
}

fn main() {
    #[cfg(windows)]
    console::attach();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = remote::run(&args) {
        std::process::exit(code);
    }
    let spec = AppSpec {
        scenes: &[
            ("party", |s: &mut State| s.select_view(View::Party)),
            ("playlist", |s: &mut State| {
                let id = s.lib.playlists[0].id;
                s.select_view(View::Playlist(id));
            }),
            ("menu", |s: &mut State| s.menu = Some(menus::Menu::sample(s))),
            ("shortcuts", |s: &mut State| s.dialog = Some(dialogs::Dialog::Shortcuts)),
            ("notice", |s: &mut State| s.dialog = Some(dialogs::Dialog::Notice("Couldn't play “Lazy Afternoon”: it's Opus audio, which Stereo can't decode yet".into()))),
            ("settings", |s: &mut State| prefs::open(s, prefs::Tab::Playback)),
            ("settings-library", |s: &mut State| prefs::open(s, prefs::Tab::Library)),
            ("settings-online", |s: &mut State| prefs::open(s, prefs::Tab::Online)),
            ("settings-general", |s: &mut State| prefs::open(s, prefs::Tab::General)),
            ("rename", |s: &mut State| {
                s.table.select(s.row_keys[3].clone());
                s.settings.rename_pattern = "/music/<artist>/<album>/<tracknumber>. <title>".into();
                filesdialog::open(s, filesdialog::Tool::Rename);
            }),
            ("albums", |s: &mut State| s.select_view(View::Albums)),
            ("bookmarks", dialogs::open_bookmarks),
            ("query", |s: &mut State| {
                s.search = TextEdit::new("&(genre = |(rock, pop), #(rating >= 3))");
                s.refresh();
            }),
            ("query-mistake", |s: &mut State| {
                s.search = TextEdit::new("#(rating >= ");
                s.refresh();
            }),
            ("lyrics", |s: &mut State| {
                s.settings.lyrics = true;
                s.lyrics = lyricspane::Pane::sample(s.now.map(|n| n.track));
            }),
            ("smart-editor", |s: &mut State| smartedit::open_new(s)),
            ("info", |s: &mut State| {
                if let Some(&id) = s.rows.get(3) {
                    s.table.select(id.to_string());
                }
                info::open(s);
            }),
            ("columns", |s: &mut State| {
                s.settings.hidden_columns.clear();
                s.settings.density = settings::Density::Compact;
                s.settings.accent = settings::Accent::Green;
            }),
            ("dark", |s: &mut State| s.settings.theme = settings::Theme::Dark),
            ("light", |s: &mut State| s.settings.theme = settings::Theme::Light),
            ("no-browser", |s: &mut State| {
                s.settings.browser = false;
                s.refresh();
            }),
        ],
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(keys::window_key),
        min_size: Some((760.0, 460.0)),
        ..AppSpec::new("Stereo", (1180.0, 760.0), init, view)
    };
    App::new(spec).on_close(on_close).on_quit(on_close).run();
}
