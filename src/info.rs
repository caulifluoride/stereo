//! Get Info: a song's tags (or several songs' at once) to read and change, its artwork to
//! replace or take out, and where its file is. With several songs, a field they disagree on
//! shows empty with "Mixed" in it, and only fields that are typed in change. The library
//! takes changes at once; a worker writes them into the files.

use std::collections::HashSet;

use rune::{El, FileDialogOptions, ScrollSpec, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog as KitDialog, Kit, ScrollBar, TextInput};

use crate::dialogs::Dialog;
use crate::library::{TagEdit, Track, TrackId};
use crate::rows::View;
use crate::{State, lcd, partyview};

const FIELDS: [&str; N] = ["Name", "Artist", "Album", "Album Artist", "Genre", "Year", "Track", "Disc", "BPM", "Composer", "Performer", "Conductor", "Grouping", "Comment"];
const N: usize = 14;
/// The fields that hold numbers, and are as narrow as one.
const NUMBERS: std::ops::RangeInclusive<usize> = 5..=8;

pub struct Draft {
    pub ids: Vec<TrackId>,
    pub edits: [TextEdit; N],
    /// What each field held when the window opened (empty where the songs disagree).
    original: [String; N],
    mixed: [bool; N],
    /// New artwork for every song, or `Some(None)` to take it out.
    cover: Option<Option<Vec<u8>>>,
    /// Some of the songs' files can't be written (read-only, or held open elsewhere).
    unwritable: bool,
}

fn values(t: &Track) -> [String; N] {
    let n = |v: Option<u32>| v.map(|v| v.to_string()).unwrap_or_default();
    [t.title.clone(), t.artist.clone(), t.album.clone(), t.album_artist.clone(), t.genre.clone(), n(t.year), n(t.track_no), n(t.disc_no),
        t.bpm.map(|b| crate::tags::trim_number(f64::from(b))).unwrap_or_default(),
        t.composer.clone(), t.performer.clone(), t.conductor.clone(), t.grouping.clone(), t.comment.clone()]
}

/// Opens Get Info on the songs selected.
pub fn open(s: &mut State) {
    let ids = if s.view == View::Party {
        let sel = partyview::selected(s);
        s.party_rows.iter().filter(|(e, _)| sel.contains(&e.serial)).map(|(e, _)| e.track).collect()
    } else {
        s.selected_tracks()
    };
    let ts: Vec<&Track> = ids.iter().filter_map(|&id| s.lib.get(id)).collect();
    let Some(first) = ts.first() else { return };
    let mut original = values(first);
    let mut mixed = [false; N];
    for t in &ts[1..] {
        for (i, v) in values(t).into_iter().enumerate() {
            if v != original[i] {
                mixed[i] = true;
            }
        }
    }
    for (i, m) in mixed.iter().enumerate() {
        if *m {
            original[i].clear();
        }
    }
    let edits = original.clone().map(TextEdit::new);
    // Read-only files (or ones another program holds) can't take their tags; say so before
    // Save rather than failing quietly after it.
    let unwritable = ts.iter().any(|t| t.path.exists() && std::fs::OpenOptions::new().write(true).open(&t.path).is_err());
    s.menu = None;
    s.info = Some(Draft { ids, edits, original, mixed, cover: None, unwritable });
    s.dialog = Some(Dialog::Info);
}

fn close(s: &mut State) {
    s.info = None;
    s.dialog = None;
}

fn number(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() { Some(0) } else { s.split('/').next()?.trim().parse().ok() }
}

/// The changes the draft makes: the fields typed in, and the artwork.
fn edit(d: &Draft) -> TagEdit {
    let changed = |i: usize| {
        let t = d.edits[i].text.trim();
        let was = d.original[i].trim();
        // A mixed field changes only when something is typed in it.
        (if d.mixed[i] { !t.is_empty() } else { t != was }).then(|| t.to_string())
    };
    let num = |i: usize| changed(i).and_then(|v| number(&v));
    TagEdit {
        title: changed(0),
        artist: changed(1),
        album: changed(2),
        album_artist: changed(3),
        genre: changed(4),
        year: num(5),
        track_no: num(6),
        disc_no: num(7),
        bpm: changed(8).and_then(|v| if v.is_empty() { Some(0.0) } else { v.replace(',', ".").parse().ok().filter(|b: &f32| b.is_finite() && *b >= 0.0) }),
        composer: changed(9),
        performer: changed(10),
        conductor: changed(11),
        grouping: changed(12),
        comment: changed(13),
        cover: d.cover.clone(),
    }
}

fn save(s: &mut State) {
    let Some(d) = s.info.take() else { return };
    s.dialog = None;
    let e = edit(&d);
    if e.is_empty() {
        return;
    }
    s.write_edits(d.ids.iter().map(|&id| (id, e.clone())).collect());
}

fn choose_art(_: &mut State, tx: &mut Tx) {
    let options = FileDialogOptions { title: "Choose Artwork".into(), ..Default::default() }.filter("Images", &["jpg", "jpeg", "png", "webp", "gif", "bmp"]);
    tx.open_file(options, |s: &mut State, result, _| match result {
        Ok(Some(path)) => match std::fs::read(&path) {
            Ok(b) => {
                if let Some(d) = &mut s.info {
                    d.cover = Some(Some(b));
                }
            }
            Err(e) => s.notice = Some(format!("Couldn't read {}: {e}", path.display())),
        },
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("Couldn't open the file chooser: {e}")),
    });
}

pub fn layer(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(d) = &s.info else { return };
    let n = d.ids.len();
    let title = if n == 1 { s.lib.get(d.ids[0]).map_or_else(|| "Get Info".into(), |t| t.title.clone()) } else { format!("{n} Songs") };
    let mut form = col().key("info-fields").w_full().gap(8.0);
    for (i, name) in FIELDS.iter().enumerate() {
        let width = if NUMBERS.contains(&i) { 80.0 } else { 320.0 };
        let input = TextInput::new(&d.edits[i])
            .label(*name)
            .placeholder(if d.mixed[i] { "Mixed" } else { "" })
            .width(Some(width))
            .on_edit(move |s: &mut State| match s.info.as_mut() {
                Some(d) => &mut d.edits[i],
                None => &mut s.scratch,
            })
            .on_submit(|s: &mut State, _| save(s))
            .build(k)
            .key(format!("info-{i}"));
        form = form.child(row().w_full().gap(12.0).center_y()
            .child(text(*name).font(k.ty.ui).color(k.c.text_muted).w(96.0).align(rune::Align::End))
            .child(input));
    }
    let art_state = match &d.cover {
        None => "Artwork stays as it is.",
        Some(Some(_)) => "New artwork will be saved.",
        Some(None) => "The artwork will be taken out.",
    };
    let art = row().key("info-art").w_full().gap(8.0).center_y()
        .child(text("Artwork").font(k.ty.ui).color(k.c.text_muted).w(96.0).align(rune::Align::End))
        .child(Button::new("Choose…").variant(ButtonVariant::Outline).control_size(ControlSize::Small).on_press_tx(choose_art).build(k).key("info-choose"))
        .child(Button::new("Remove").variant(ButtonVariant::Outline).control_size(ControlSize::Small).on_press(|s: &mut State| {
            if let Some(d) = &mut s.info {
                d.cover = Some(None);
            }
        }).build(k).key("info-remove"))
        .child(text(art_state).font(k.ty.small).color(k.c.text_muted));
    form = form.child(art);
    if n == 1
        && let Some(t) = s.lib.get(d.ids[0])
    {
        let mut facts = format!("{}, {}, {:.1} MB", t.kind(), lcd::clock(t.duration), t.size as f64 / 1e6);
        if let Some(b) = t.bitrate {
            facts.push_str(&format!(", {b} kbps"));
        }
        if let Some(r) = t.sample_rate {
            facts.push_str(&format!(", {} kHz", crate::tags::trim_number(f64::from(r) / 1000.0)));
        }
        if let Some(d) = t.bit_depth {
            facts.push_str(&format!(", {d}-bit"));
        }
        facts.push_str(&format!(" · played {} times, skipped {}", t.plays, t.skips));
        form = form
            .child(row().w_full().gap(12.0).child(text("Kind").font(k.ty.ui).color(k.c.text_muted).w(96.0).align(rune::Align::End)).child(text(facts).font(k.ty.small).color(k.c.text_muted).wrap().grow(1.0).min_w(0.0)))
            .child(row().w_full().gap(12.0).child(text("Where").font(k.ty.ui).color(k.c.text_muted).w(96.0).align(rune::Align::End)).child(text(t.path.display().to_string()).font(k.ty.small).color(k.c.text_muted).wrap().grow(1.0).min_w(0.0)));
    }
    let ids: HashSet<TrackId> = d.ids.iter().copied().collect();
    let missing = ids.iter().any(|id| s.missing.contains(id));
    let warning = match (missing, d.unwritable) {
        (true, true) => "Some files are missing or read-only; their tags change in the library only.",
        (true, false) => "Some files are missing; their tags change in the library only.",
        (false, true) => "Some files are read-only or open elsewhere; their tags change in the library only.",
        (false, false) => "",
    };
    let buttons = row().key("info-buttons").w_full().gap(8.0).pt(6.0)
        .child(if warning.is_empty() { spacer() } else { text(warning).font(k.ty.small).color(k.c.text_muted) })
        .child(spacer())
        .child(Button::new("Cancel").variant(ButtonVariant::Outline).on_press(close).build(k).key("info-cancel"))
        .child(Button::new("Save").variant(ButtonVariant::Contrast).on_press(save).build(k).key("info-save"));
    let fields = col().key("info-scroll").w_full().grow(1.0).min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(form)
        .scroll_bar(k);
    let body = col().w_full().grow(1.0).min_h(0.0).px(16.0).pb(16.0).gap(10.0)
        .child(fields)
        .child(buttons);
    KitDialog::new("info", title)
        .description(if n == 1 {
            if d.unwritable { "Changes can't be written to this file; they change in the library only." } else { "Changes are saved into the song's file." }
        } else {
            "Fields you type in change every song; the others stay as they are."
        })
        .child(body)
        .width(520.0)
        .open(true)
        .on_close(close)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(original: [&str; 8], mixed: [bool; N], now: [&str; 8]) -> Draft {
        let all = |a: [&str; 8]| -> [String; N] { std::array::from_fn(|i| a.get(i).copied().unwrap_or_default().to_string()) };
        let (original, now) = (all(original), all(now));
        Draft { ids: vec![1], edits: now.map(TextEdit::new), original, mixed, cover: None, unwritable: false }
    }

    #[test]
    fn only_fields_that_changed_are_written() {
        let d = draft(["T", "A", "Al", "", "Pop", "2001", "3", ""], [false; N], ["T", "B", "Al", "", "", "2002", "3/12", ""]);
        let e = edit(&d);
        assert_eq!(e.title, None);
        assert_eq!(e.artist.as_deref(), Some("B"));
        assert_eq!(e.genre.as_deref(), Some(""), "emptied clears it");
        assert_eq!(e.year, Some(2002));
        assert_eq!(e.track_no, Some(3), "3/12 reads as track 3");
        assert_eq!(e.disc_no, None);
    }

    #[test]
    fn clearing_the_title_is_a_change_too() {
        let d = draft(["T", "A", "", "", "", "", "", ""], [false; N], ["", "A", "", "", "", "", "", ""]);
        let e = edit(&d);
        assert_eq!(e.title.as_deref(), Some(""), "an emptied name clears it, as the other fields do");
        assert!(!e.is_empty());
    }

    #[test]
    fn mixed_fields_change_only_when_typed_in() {
        let mut mixed = [false; N];
        mixed[2] = true;
        mixed[5] = true;
        let d = draft(["T", "A", "", "", "", "", "", ""], mixed, ["T", "A", "", "", "", "1999", "", ""]);
        let e = edit(&d);
        assert_eq!(e.album, None);
        assert_eq!(e.year, Some(1999));
    }
}
