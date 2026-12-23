//! The windows that change many files at once: Rename Files, Tags from File Names and Number
//! Tracks. Each shows what it will do to every song as its pattern is typed, and does nothing
//! until it's told to.

use rune::{El, ScrollSpec, TextEdit, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Checkbox, Dialog as KitDialog, Kit, ScrollBar, TextInput};

use crate::dialogs::Dialog;
use crate::filetools::{self, Clean, Move};
use crate::library::{TagEdit, TrackId};
use crate::{Job, State};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Rename,
    FromNames,
    Number,
}

enum Plan {
    Moves(Vec<Move>),
    Edits(Vec<(TrackId, Option<TagEdit>)>),
}

pub struct Draft {
    pub tool: Tool,
    ids: Vec<TrackId>,
    /// The pattern, or the first number.
    text: TextEdit,
    clean: Clean,
    underscores: bool,
    plan: Result<Plan, String>,
}

/// The most rows the preview draws; the rest are only counted.
const SHOWN: usize = 200;

pub fn open(s: &mut State, tool: Tool) {
    let ids = s.selected_tracks();
    if ids.is_empty() {
        return;
    }
    let text = match tool {
        Tool::Rename => s.settings.rename_pattern.clone(),
        Tool::FromNames => s.settings.names_pattern.clone(),
        Tool::Number => "1".into(),
    };
    s.menu = None;
    s.files = Some(Draft { tool, ids, text: TextEdit::new(text), clean: s.settings.clean, underscores: false, plan: Ok(Plan::Moves(Vec::new())) });
    s.dialog = Some(Dialog::Files);
    replan(s);
}

fn close(s: &mut State) {
    s.files = None;
    s.dialog = None;
}

fn replan(s: &mut State) {
    let Some(d) = &mut s.files else { return };
    d.plan = match d.tool {
        Tool::Rename => filetools::plan(&s.lib, &d.ids, &d.text.text, d.clean).map(Plan::Moves),
        Tool::FromNames => filetools::from_paths(&s.lib, &d.ids, &d.text.text, d.underscores).map(Plan::Edits),
        Tool::Number => match d.text.text.trim().parse::<u32>() {
            Ok(n) if n < 100_000 => Ok(Plan::Edits(filetools::number(&d.ids, n).into_iter().map(|(id, e)| (id, Some(e))).collect())),
            _ => Err("that isn't a number to start from".into()),
        },
    };
}

/// How many songs the plan changes.
fn changes(p: &Plan) -> usize {
    match p {
        Plan::Moves(ms) => ms.iter().filter(|m| m.to.as_ref().is_ok_and(|to| *to != m.from)).count(),
        Plan::Edits(es) => es.iter().filter(|(_, e)| e.is_some()).count(),
    }
}

fn apply(s: &mut State) {
    // The files may have changed since the preview was worked out.
    replan(s);
    if !s.files.as_ref().is_some_and(|d| d.plan.as_ref().is_ok_and(|p| changes(p) > 0)) {
        return;
    }
    let Some(d) = s.files.take() else { return };
    s.dialog = None;
    match d.tool {
        Tool::Rename => {
            s.settings.rename_pattern = d.text.text.trim().to_string();
            s.settings.clean = d.clean;
        }
        Tool::FromNames => s.settings.names_pattern = d.text.text.trim().to_string(),
        Tool::Number => {}
    }
    s.settings_changed();
    match d.plan {
        Ok(Plan::Moves(moves)) => {
            let (Some(wake), jobs) = (s.waker.clone(), s.jobs.clone()) else { return };
            let keep = s.lib.folders.iter().cloned().chain(rune::dirs::home()).collect();
            s.moving = true;
            let started = rune::task::spawn("stereo-rename", move || {
                let (done, failed) = filetools::rename(moves, &keep);
                let _ = jobs.send(Job::Renamed(done, failed));
                wake();
            });
            if started.is_err() {
                s.moving = false;
            }
        }
        Ok(Plan::Edits(edits)) => s.write_edits(edits.into_iter().filter_map(|(id, e)| Some((id, e?))).collect()),
        Err(_) => {}
    }
}

/// A change of tags in words: "Artist: Abba, Track: 7".
fn describe(e: &TagEdit) -> String {
    let n = |v: Option<u32>| v.map(|v| v.to_string());
    [
        ("Track", n(e.track_no)),
        ("Disc", n(e.disc_no)),
        ("Name", e.title.clone()),
        ("Artist", e.artist.clone()),
        ("Album", e.album.clone()),
        ("Album Artist", e.album_artist.clone()),
        ("Genre", e.genre.clone()),
        ("Composer", e.composer.clone()),
        ("Performer", e.performer.clone()),
        ("Conductor", e.conductor.clone()),
        ("Grouping", e.grouping.clone()),
        ("Comment", e.comment.clone()),
        ("Year", n(e.year)),
    ]
    .into_iter()
    .filter_map(|(k, v)| Some(format!("{k}: {}", v?)))
    .collect::<Vec<_>>()
    .join(", ")
}

/// Each song's line in the preview: what it is, what it will be, and whether that's a problem.
fn lines(s: &State, plan: &Plan) -> Vec<(String, String, bool)> {
    match plan {
        Plan::Moves(ms) => ms
            .iter()
            .take(SHOWN)
            .map(|m| {
                let from = filetools::short(&s.lib, &m.from);
                match &m.to {
                    Ok(to) if *to == m.from => (from, "stays as it is".into(), false),
                    Ok(to) => (from, filetools::short(&s.lib, to), false),
                    Err(e) => (from, e.clone(), true),
                }
            })
            .collect(),
        Plan::Edits(es) => es
            .iter()
            .take(SHOWN)
            .map(|(id, e)| {
                let t = s.lib.get(*id);
                let from = match s.files.as_ref().map(|d| d.tool) {
                    Some(Tool::Number) => t.map(|t| t.title.clone()),
                    _ => t.map(|t| filetools::short(&s.lib, &t.path)),
                }
                .unwrap_or_default();
                match e {
                    Some(e) => (from, describe(e), false),
                    None => (from, "doesn't fit the pattern".into(), true),
                }
            })
            .collect(),
    }
}

fn clean_box(k: &Kit, key: &'static str, label: &str, on: bool, flip: fn(&mut Clean)) -> El {
    Checkbox::new(on)
        .label(label)
        .on_toggle(move |s: &mut State| {
            if let Some(d) = &mut s.files {
                flip(&mut d.clean);
            }
            replan(s);
        })
        .build(k)
        .key(key)
}

pub fn layer(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(d) = &s.files else { return };
    let (title, about, label, button) = match d.tool {
        Tool::Rename => ("Rename Files", "Tags in angle brackets fill in: <tracknumber>. <title>. With a / the files move into folders inside your music folder.", "Pattern", "Rename"),
        Tool::FromNames => ("Tags from File Names", "Say how the files are named: <artist>/<album>/<tracknumber>. <title>. Use <_> for a part to pass over.", "Pattern", "Save Tags"),
        Tool::Number => ("Number Tracks", "Numbers the songs in the order they're listed.", "Start from", "Number"),
    };
    let field = TextInput::new(&d.text)
        .label(label)
        .invalid(d.plan.is_err())
        .width(Some(if d.tool == Tool::Number { 90.0 } else { 560.0 }))
        .on_edit(|s: &mut State| match s.files.as_mut() {
            Some(d) => &mut d.text,
            None => &mut s.scratch,
        })
        .on_change(|s: &mut State, _| replan(s))
        .on_submit(|s: &mut State, _| apply(s))
        .build(k)
        .key("files-pattern");
    let mut top = col().key("files-top").w_full().gap(10.0)
        .child(text(about).font(k.ty.small).color(k.c.text_muted).wrap())
        .child(field);
    match d.tool {
        Tool::Rename => {
            top = top.child(row().key("files-clean").w_full().gap(16.0)
                .child(clean_box(k, "clean-under", "Spaces to underscores", d.clean.underscores, |c| c.underscores = !c.underscores))
                .child(clean_box(k, "clean-windows", "Safe for Windows", d.clean.windows, |c| c.windows = !c.windows))
                .child(clean_box(k, "clean-accents", "No accents", d.clean.accents, |c| c.accents = !c.accents))
                .child(clean_box(k, "clean-lower", "Lower case", d.clean.lowercase, |c| c.lowercase = !c.lowercase)));
        }
        Tool::FromNames => {
            top = top.child(Checkbox::new(d.underscores).label("Underscores to spaces").on_toggle(|s: &mut State| {
                if let Some(d) = &mut s.files {
                    d.underscores = !d.underscores;
                }
                replan(s);
            }).build(k).key("files-underscores"));
        }
        Tool::Number => {}
    }
    let mut list = col().key("files-list").w_full().gap(6.0);
    let (count, total) = match &d.plan {
        Ok(p) => {
            for (i, (from, to, bad)) in lines(s, p).into_iter().enumerate() {
                list = list.child(col().key(format!("file-{i}")).w_full().gap(1.0)
                    .child(text(from).font(k.ty.caption()).color(k.c.text_muted).truncate())
                    .child(text(to).font(k.ty.small).color(if bad { k.c.warning.fg } else { k.c.text_base }).truncate()));
            }
            if d.ids.len() > SHOWN {
                list = list.child(text(format!("…and {} more", d.ids.len() - SHOWN)).font(k.ty.small).color(k.c.text_muted));
            }
            (changes(p), d.ids.len())
        }
        Err(e) => {
            list = list.child(text(e.clone()).font(k.ty.small).color(k.c.warning.fg).wrap());
            (0, d.ids.len())
        }
    };
    let list = col().key("files-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(list).scroll_bar(k);
    let buttons = row().key("files-buttons").w_full().gap(8.0).center_y()
        .child(text(format!("{count} of {total} {} will change", if total == 1 { "song" } else { "songs" })).font(k.ty.small).color(k.c.text_muted))
        .child(spacer())
        .child(Button::new("Cancel").variant(ButtonVariant::Outline).on_press(close).build(k).key("files-cancel"))
        .child(Button::new(button).variant(ButtonVariant::Contrast).disabled(count == 0).on_press(apply).build(k).key("files-apply"));
    let body = col().w_full().grow(1.0).min_h(0.0).px(16.0).pb(16.0).gap(12.0).child(top).child(list).child(buttons);
    KitDialog::new("files", title).child(body).width(620.0).open(true).on_close(close).build(k, layer);
}
