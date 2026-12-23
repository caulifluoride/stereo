//! The windows over the app: confirming songs leave the library, the sleep timer, the
//! keyboard shortcuts, About and the whole of a message the LCD cut short. Settings, Get Info and the smart playlist editor have
//! modules of their own.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use rune::{El, ScrollSpec, TextEdit, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog as KitDialog, IconButton, IconButtonVariant, Kit, ScrollBar, TextInput};

use crate::control::Sleep;
use crate::library::{Bookmark, TrackId};
use crate::{State, icons};

#[derive(Clone, PartialEq, Debug)]
pub enum Dialog {
    ConfirmRemove(Vec<TrackId>),
    Shortcuts,
    About,
    Settings(crate::prefs::Tab),
    Info,
    SmartEditor,
    Sleep,
    /// Rename Files and its like.
    Files,
    /// Places in the song playing.
    Bookmarks,
    /// A notice in full, to read and copy.
    Notice(String),
}

pub const SHORTCUTS: &[(&str, &str)] = &[
    ("Space", "Play or pause"),
    ("Ctrl+Right / Ctrl+Left", "Next / previous song"),
    ("Ctrl+Up / Ctrl+Down", "Volume up / down"),
    ("Return or double-click", "Play the selected song"),
    ("Ctrl+1 … Ctrl+5, Ctrl+0", "Rate the selection, or clear its rating"),
    ("Delete", "Remove the selection from the playlist or Party Shuffle"),
    ("Alt+Up / Alt+Down", "Move songs up or down in a playlist, Up Next or Party Shuffle"),
    ("Ctrl+I", "Get Info on the selection"),
    ("Ctrl+Shift+Return", "Play the selection next (Up Next)"),
    ("Ctrl+F", "Search"),
    ("Ctrl+L", "Go to the song playing"),
    ("Ctrl+N / Ctrl+Alt+N", "New playlist / new smart playlist"),
    ("Ctrl+,", "Settings"),
    ("Ctrl+O", "Add a folder to the library"),
    ("Ctrl+B / Ctrl+G", "Show or hide the browser / the artwork"),
    ("Ctrl+Y", "Show or hide the lyrics"),
    ("Ctrl+D", "Bookmarks in the song playing"),
    ("Ctrl+J", "Show Albums"),
    ("Ctrl+P", "Show Party Shuffle"),
];

fn close(s: &mut State) {
    s.dialog = None;
}

fn sleep_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let choice = |label: &str, key: &'static str, sleep: Option<Sleep>| {
        Button::new(label).variant(ButtonVariant::Outline).control_size(ControlSize::Small).on_press(move |s: &mut State| {
            close(s);
            s.set_sleep(sleep);
        }).build(k).key(key)
    };
    let mins = |m: u64| Some(Sleep::At(Instant::now() + Duration::from_secs(m * 60)));
    let now = match s.sleep {
        None => "Off".to_string(),
        Some(Sleep::EndOfSong) => "Stops at the end of this song.".into(),
        Some(Sleep::EndOfAlbum) => "Stops at the end of this album.".into(),
        Some(Sleep::At(_)) => format!("Pauses in {} minutes.", s.sleep_left().map_or(0, |d| d.as_secs().div_ceil(60))),
    };
    let times = row().key("sleep-times").gap(6.0)
        .child(choice("15 min", "sleep-15", mins(15)))
        .child(choice("30 min", "sleep-30", mins(30)))
        .child(choice("45 min", "sleep-45", mins(45)))
        .child(choice("1 hour", "sleep-60", mins(60)))
        .child(choice("90 min", "sleep-90", mins(90)));
    let ends = row().key("sleep-ends").gap(6.0)
        .child(choice("End of Song", "sleep-song", Some(Sleep::EndOfSong)))
        .child(choice("End of Album", "sleep-album", Some(Sleep::EndOfAlbum)))
        .child(spacer())
        .child(choice("Turn Off", "sleep-off", None));
    let body = col().w_full().px(16.0).pb(16.0).gap(10.0)
        .child(text(now).font(k.ty.ui).color(k.c.text_muted))
        .child(times)
        .child(ends);
    KitDialog::new("sleep", "Sleep Timer").description("Stop the music after a while.").child(body).width(460.0).fit().open(true).on_close(close).build(k, layer);
}

pub fn open_bookmarks(s: &mut State) {
    s.menu = None;
    if s.now.is_some() {
        s.scratch = TextEdit::new("");
        s.dialog = Some(Dialog::Bookmarks);
    }
}

fn add_bookmark(s: &mut State) {
    let (at, name) = (s.pos, s.scratch.text.trim().to_string());
    if let Some(t) = s.now.and_then(|n| s.lib.get_mut(n.track)) {
        t.bookmarks.push(Bookmark { at, name });
        t.bookmarks.sort_by(|a, b| a.at.total_cmp(&b.at));
        s.scratch = TextEdit::new("");
        s.changed();
    }
}

fn bookmarks(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(t) = s.now.and_then(|n| s.lib.get(n.track)) else { return };
    let mut list = col().key("bookmark-list").w_full().gap(4.0);
    for (i, b) in t.bookmarks.iter().enumerate() {
        let (id, at, gone) = (t.id, b.at, b.clone());
        list = list.child(row().key(format!("bookmark-{i}")).w_full().gap(8.0).center_y()
            .child(Button::new(crate::lcd::clock(at)).variant(ButtonVariant::Outline).control_size(ControlSize::Small).on_press(move |s: &mut State| {
                if s.now.is_some_and(|n| n.track == id) {
                    s.seek(at);
                }
            }).build(k).key("go"))
            .child(text(b.name.clone()).font(k.ty.ui).color(k.c.text_base).truncate().grow(1.0).min_w(0.0))
            .child(IconButton::new(&icons::MINUS).variant(IconButtonVariant::GhostMuted).label("Remove bookmark").help("Remove bookmark").on_press(move |s: &mut State| {
                if let Some(t) = s.lib.get_mut(id) {
                    t.bookmarks.retain(|b| *b != gone);
                    s.changed();
                }
            }).build(k).key("remove")));
    }
    if t.bookmarks.is_empty() {
        list = list.child(text("No bookmarks in this song yet.").font(k.ty.ui).color(k.c.text_muted));
    }
    let list = col().key("bookmark-scroll").w_full().max_h(260.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(list).scroll_bar(k);
    let add = row().key("bookmark-add").w_full().gap(8.0).center_y()
        .child(TextInput::new(&s.scratch).label("Name").placeholder("Name (optional)").width(Some(260.0)).on_edit(|s: &mut State| &mut s.scratch).on_submit(|s: &mut State, _| add_bookmark(s)).build(k).key("bookmark-name"))
        .child(Button::new("Add Here").variant(ButtonVariant::Contrast).on_press(add_bookmark).build(k).key("bookmark-here"));
    let body = col().w_full().px(16.0).pb(16.0).gap(12.0).child(list).child(add);
    KitDialog::new("bookmarks", "Bookmarks").description(t.title.clone()).child(body).width(420.0).fit().open(true).on_close(close).build(k, layer);
}

pub fn layer(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(d) = &s.dialog else { return };
    match d {
        Dialog::Settings(tab) => crate::prefs::layer(s, k, layer, *tab),
        Dialog::Info => crate::info::layer(s, k, layer),
        Dialog::SmartEditor => crate::smartedit::layer(s, k, layer),
        Dialog::Sleep => sleep_dialog(s, k, layer),
        Dialog::Files => crate::filesdialog::layer(s, k, layer),
        Dialog::Bookmarks => bookmarks(s, k, layer),
        Dialog::ConfirmRemove(ids) => {
            let n = ids.len();
            let what = if n == 1 { "this song".to_string() } else { format!("these {n} songs") };
            let ids: HashSet<TrackId> = ids.iter().copied().collect();
            let buttons = row().key("confirm-buttons").w_full().gap(8.0)
                .child(spacer())
                .child(Button::new("Cancel").variant(ButtonVariant::Outline).on_press(close).build(k).key("cancel"))
                .child(Button::new("Remove").variant(ButtonVariant::Contrast).on_press(move |s: &mut State| {
                    close(s);
                    s.remove_tracks(&ids);
                }).build(k).key("remove"));
            KitDialog::new("confirm-remove", format!("Remove {what} from your library?"))
                .description("They also leave every playlist and Party Shuffle. The files stay on disk.")
                .child(buttons)
                .width(420.0)
                .open(true)
                .on_close(close)
                .build(k, layer);
        }
        Dialog::Shortcuts => {
            let mut list = col().key("shortcut-list").w_full().gap(6.0);
            for (keys, what) in SHORTCUTS {
                list = list.child(row().w_full().gap(12.0)
                    .child(text(*keys).font(k.ty.small_medium).color(k.c.text_base).w(170.0))
                    .child(text(*what).font(k.ty.small).color(k.c.text_muted).wrap().grow(1.0).min_w(0.0)));
            }
            let list = col().key("shortcut-scroll").w_full().grow(1.0).min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(list)
                .scroll_bar(k);
            let body = col().w_full().grow(1.0).min_h(0.0).px(16.0).pb(16.0).child(list);
            KitDialog::new("shortcuts", "Keyboard Shortcuts").child(body).width(480.0).open(true).on_close(close).build(k, layer);
        }
        Dialog::Notice(msg) => {
            let copy = msg.clone();
            let buttons = row().key("notice-buttons").w_full().gap(8.0)
                .child(spacer())
                .child(Button::new("Copy").variant(ButtonVariant::Outline).on_press_tx(move |_: &mut State, tx| tx.copy(copy.clone())).build(k).key("notice-copy"))
                .child(Button::new("OK").variant(ButtonVariant::Contrast).on_press(close).build(k).key("notice-ok"));
            // A fitted dialog must stay inside the smallest window, so a long message
            // scrolls instead of pushing the buttons off the bottom.
            let message = col().key("notice-scroll").w_full().max_h(280.0).min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(text(msg.clone()).key("notice-text").font(k.ty.ui).color(k.c.text_base).wrap().selectable(true))
                .scroll_bar(k);
            let body = col().w_full().px(16.0).pb(16.0).gap(14.0)
                .child(message)
                .child(buttons);
            KitDialog::new("notice", "Message").child(body).width(480.0).fit().open(true).on_close(close).build(k, layer);
        }
        Dialog::About => {
            let body = col().gap(6.0)
                .child(text(format!("Stereo {}", env!("CARGO_PKG_VERSION"))).font(k.ty.ui_medium).color(k.c.text_base))
                .child(text("A music player in the spirit of iTunes 4 to 7, with Party Shuffle. Drawn with Rune; decoded by symphonia.").font(k.ty.small).color(k.c.text_muted).wrap());
            KitDialog::new("about", "About Stereo").child(body).width(380.0).open(true).on_close(close).build(k, layer);
        }
    }
}
