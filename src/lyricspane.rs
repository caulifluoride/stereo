//! The lyrics pane down the right: the words of the song playing, the line being sung lit and
//! kept in view if the words carry times. Clicking a timed line goes to it.

use rune::{El, ScrollSpec, Tx, col, text};
use rune_kit::{Kit, ScrollBar};

use crate::library::TrackId;
use crate::lyrics::Lyrics;
use crate::{Job, State};

const WIDTH: f32 = 280.0;

#[derive(Default)]
pub struct Pane {
    /// The song the words are for, and whether they've been read.
    track: Option<TrackId>,
    read: bool,
    words: Option<Lyrics>,
    line: Option<usize>,
}

impl Pane {
    /// Made-up words, for the headless `lyrics` scene.
    pub fn sample(track: Option<TrackId>) -> Pane {
        let words = Lyrics::parse("[00:40]Lights along the water\n[00:52]Counting out the tide\n[01:02]Hold the line a little longer\n[01:14]Nobody has to hide\n[01:25]\n[01:30]Lights along the water");
        Pane { track, read: true, words: Some(words), line: None }
    }
}

/// Keeps the pane on the song playing and the line being sung. True if either changed.
pub fn follow(s: &mut State, tx: &mut Tx) -> bool {
    if !s.settings.lyrics {
        return false;
    }
    let now = s.now.map(|n| n.track);
    let mut changed = false;
    if s.lyrics.track != now {
        s.lyrics = Pane { track: now, ..Pane::default() };
        changed = true;
        if let (Some(t), Some(wake)) = (now.and_then(|id| s.lib.get(id)), s.waker.clone()) {
            let (id, path, jobs) = (t.id, t.path.clone(), s.jobs.clone());
            let _ = rune::task::spawn("stereo-lyrics", move || {
                let _ = jobs.send(Job::Lyrics(id, Lyrics::read(&path)));
                wake();
            });
        }
    }
    let line = s.lyrics.words.as_ref().and_then(|w| w.line_at(s.pos));
    if line != s.lyrics.line {
        s.lyrics.line = line;
        changed = true;
        if let Some(i) = line {
            tx.scroll_into_view(format!("lyric-{i}"));
        }
    }
    changed
}

/// The words of song `id` were read.
pub fn arrived(s: &mut State, id: TrackId, words: Option<Lyrics>) {
    if s.lyrics.track == Some(id) {
        s.lyrics.words = words;
        s.lyrics.read = true;
    }
}

pub fn view(s: &State, k: &Kit) -> El {
    let p = &s.lyrics;
    let note = |t: &str| text(t.to_string()).font(k.ty.ui).color(k.c.text_muted).wrap();
    let mut words = col().key("lyric-lines").w_full().gap(6.0).py(12.0);
    match &p.words {
        Some(w) => {
            for (i, (at, line)) in w.lines.iter().enumerate() {
                let sung = p.line == Some(i);
                // An empty line keeps its height.
                let shown = if line.is_empty() { "\u{a0}".to_string() } else { line.clone() };
                let mut e = text(shown).key(format!("lyric-{i}")).font(if sung { k.ty.ui_medium } else { k.ty.ui })
                    .color(if sung { k.c.text_accent } else if at.is_some() { k.c.text_muted } else { k.c.text_base }).wrap();
                if let Some(at) = *at {
                    e = e.on_press(move |s: &mut State| s.seek(at));
                }
                words = words.child(e);
            }
        }
        None if p.track.is_none() => words = words.child(note("Nothing playing.")),
        None if !p.read => {}
        None => words = words.child(note("No lyrics. They're read from the song's tags, or an .lrc or .txt file beside it with the same name.")),
    }
    col().key("lyrics").w(WIDTH).h_full().fill(k.c.layer_01).border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_weak)
        .child(col().key("lyrics-scroll").w_full().grow(1.0).min_h(0.0).px(14.0).scroll(ScrollSpec { stick_bottom: false }).child(words).scroll_bar(k))
}
