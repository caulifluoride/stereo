//! The track list for Music, the smart playlists and playlists, the column browser over it,
//! and the status bar under everything.

use std::borrow::Cow;

use rune::{Align, Color, El, PointerPress, col, el, icon, row, spacer, text};
use rune_kit::{Cell, Kit, Table, TableColumn, TableStyle};

use crate::library::{Track, TrackId};
use crate::menus::Menu;
use crate::rows::View;
use crate::settings::COLUMNS;
use crate::{State, icons, lcd};

/// Selects row `key` under a right-click (unless it's already part of the selection) and opens
/// the track menu there.
fn track_menu(s: &mut State, key: &str, at: PointerPress) {
    if !s.table.is_selected(key) {
        s.table.select(key);
    }
    s.menu = Some(Menu::Tracks { at });
    s.request_art();
}

/// A text cell that opens the track menu on a right-click anywhere in it.
pub fn cell_text(style: &TableStyle, t: impl Into<String>, color: Color, align: Align, menu: impl Fn(&mut State, PointerPress) + 'static) -> Cell {
    let t = t.into();
    let label = text(t.clone()).font(style.font).color(color).align(align).truncate().shrink().min_w(0.0).help_when_truncated(t);
    let mut r = row().w_full().h_full().center_y().child(label);
    if align == Align::End {
        r = r.justify_end();
    }
    Cell::el(r.on_secondary_press(move |s: &mut State, p, _| menu(s, p)))
}

/// Five stars, the ones up to the rating lit. A click sets the rating; clicking the rating it
/// already has clears it.
pub fn stars(k: &Kit, rating: u8, set: impl Fn(&mut State, u8) + Clone + 'static) -> El {
    let mut r = row().gap(1.0).center_y().role("group").label(format!("{rating} stars"));
    for n in 1..=5u8 {
        let lit = n <= rating;
        let set = set.clone();
        r = r.child(
            el().key(format!("star{n}")).size(13.0, 16.0).center()
                .child(icon(if lit { &icons::STAR } else { &icons::DOT }, if lit { 11.0 } else { 12.0 }).color(if lit { k.c.text_base } else { k.c.icon_faint }))
                .on_press(move |s: &mut State| set(s, if rating == n { 0 } else { n })),
        );
    }
    r
}

pub fn rate(s: &mut State, id: TrackId, n: u8) {
    if let Some(t) = s.lib.get_mut(id) {
        t.rate(n);
        s.changed();
        s.refresh();
    }
}

/// The speaker beside the song playing, or a warning beside one whose file is gone.
pub fn now_mark(s: &State, k: &Kit, id: TrackId) -> Cell {
    match s.now.filter(|n| n.track == id) {
        Some(n) => Cell::el(icon(if n.playing { &icons::SPEAKER } else { &icons::SPEAKER_OFF }, 13.0).color(k.c.text_accent)),
        None if s.missing.contains(&id) => Cell::el(icon(&icons::WARN, 13.0).color(k.c.warning.fg).help("The file is missing")),
        None => Cell::text(""),
    }
}

/// A Unix time as the day it fell on, `2026-11-21`, in UTC.
pub fn date(secs: u64) -> String {
    // Howard Hinnant's days-to-civil.
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y}-{m:02}-{d:02}")
}

fn num(v: Option<u32>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

fn year(t: &Track) -> String {
    t.year.map(|y| y.to_string()).unwrap_or_default()
}

fn plays(t: &Track) -> String {
    if t.plays == 0 { String::new() } else { t.plays.to_string() }
}

/// The song list's column `id`, as it's laid out.
fn column(id: &str) -> TableColumn {
    match id {
        "pos" => TableColumn::new("pos", "#").width(36.0).align(Align::End).resizable(false),
        "name" => TableColumn::new("name", "Name").flex(2.2).min(140.0).sortable(),
        "time" => TableColumn::new("time", "Time").width(58.0).min(48.0).max(90.0).align(Align::End).sortable(),
        "artist" => TableColumn::new("artist", "Artist").flex(1.4).min(90.0).sortable(),
        "albumartist" => TableColumn::new("albumartist", "Album Artist").flex(1.2).min(90.0).sortable(),
        "album" => TableColumn::new("album", "Album").flex(1.4).min(90.0).sortable(),
        "disc" => TableColumn::new("disc", "Disc").width(46.0).align(Align::End).sortable(),
        "track" => TableColumn::new("track", "Track").width(52.0).align(Align::End).sortable(),
        "genre" => TableColumn::new("genre", "Genre").flex(0.8).min(70.0).sortable(),
        "year" => TableColumn::new("year", "Year").width(60.0).align(Align::End).sortable(),
        "rating" => TableColumn::new("rating", "Rating").width(92.0).resizable(false).sortable(),
        "plays" => TableColumn::new("plays", "Plays").width(54.0).align(Align::End).sortable(),
        "skips" => TableColumn::new("skips", "Skips").width(54.0).align(Align::End).sortable(),
        "last" => TableColumn::new("last", "Last Played").width(96.0).align(Align::End).sortable(),
        "composer" => TableColumn::new("composer", "Composer").flex(1.2).min(90.0).sortable(),
        "grouping" => TableColumn::new("grouping", "Grouping").flex(0.8).min(70.0).sortable(),
        "comment" => TableColumn::new("comment", "Comment").flex(1.2).min(90.0).sortable(),
        "bpm" => TableColumn::new("bpm", "BPM").width(54.0).align(Align::End).sortable(),
        "bitrate" => TableColumn::new("bitrate", "Bit Rate").width(74.0).align(Align::End).sortable(),
        "format" => TableColumn::new("format", "Kind").width(58.0).sortable(),
        _ => TableColumn::new("added", "Date Added").width(96.0).align(Align::End).sortable(),
    }
}

fn tracks_table(s: &State, k: &Kit) -> El {
    let style = TableStyle { row_height: s.settings.density.row_height(), ..TableStyle::from_kit(k) };
    let kit = k.clone();
    // The position column means something where the list has an order of its own.
    let ordered = matches!(s.view, View::Playlist(_) | View::UpNext);
    let mut t = Table::new(|s: &State| &s.table, |s: &mut State| &mut s.table, |s: &State| s.rows.len(), |s: &State, i| Cow::Borrowed(s.row_keys[i].as_str()))
        .name("Songs")
        .style(style)
        .column(TableColumn::new("now", "").width(26.0).resizable(false));
    for (id, _) in COLUMNS {
        if (*id == "pos" && !ordered) || !s.settings.shows(id) {
            continue;
        }
        t = t.column(column(id));
    }
    t.cell(move |s: &State, i, col| {
        let id = s.rows[i];
        let Some(t) = s.lib.get(id) else { return Cell::text("") };
        let key = s.row_keys[i].clone();
        let menu = move |s: &mut State, p| track_menu(s, &key, p);
        let (base, muted) = (style.text, style.muted);
        match col {
            "now" => now_mark(s, &kit, id),
            "pos" => cell_text(&style, (i + 1).to_string(), muted, Align::End, menu),
            "name" => cell_text(&style, &t.title, base, Align::Start, menu),
            "time" => cell_text(&style, lcd::clock(t.duration), muted, Align::End, menu),
            "artist" => cell_text(&style, &t.artist, base, Align::Start, menu),
            "album" => cell_text(&style, &t.album, base, Align::Start, menu),
            "genre" => cell_text(&style, &t.genre, muted, Align::Start, menu),
            "albumartist" => cell_text(&style, &t.album_artist, base, Align::Start, menu),
            "disc" => cell_text(&style, num(t.disc_no), muted, Align::End, menu),
            "track" => cell_text(&style, num(t.track_no), muted, Align::End, menu),
            "year" => cell_text(&style, year(t), muted, Align::End, menu),
            "plays" => cell_text(&style, plays(t), muted, Align::End, menu),
            "skips" => cell_text(&style, if t.skips == 0 { String::new() } else { t.skips.to_string() }, muted, Align::End, menu),
            "last" => cell_text(&style, t.last_played.map(date).unwrap_or_default(), muted, Align::End, menu),
            "added" => cell_text(&style, if t.added == 0 { String::new() } else { date(t.added) }, muted, Align::End, menu),
            "composer" => cell_text(&style, &t.composer, base, Align::Start, menu),
            "grouping" => cell_text(&style, &t.grouping, muted, Align::Start, menu),
            "comment" => cell_text(&style, &t.comment, muted, Align::Start, menu),
            "bpm" => cell_text(&style, t.bpm.map(|b| format!("{b:.0}")).unwrap_or_default(), muted, Align::End, menu),
            "bitrate" => cell_text(&style, t.bitrate.map(|b| format!("{b} kbps")).unwrap_or_default(), muted, Align::End, menu),
            "format" => cell_text(&style, t.kind(), muted, Align::Start, menu),
            "rating" => Cell::el(stars(&kit, t.rating, move |s: &mut State, n| rate(s, id, n))),
            _ => Cell::text(""),
        }
    })
    .on_sort(|s: &mut State, _, _, _| s.refresh())
    .on_select(|s: &mut State, _, _| s.request_art())
    .on_open(|s: &mut State, id, _| {
        if let Some(i) = s.row_keys.iter().position(|k| k == id) {
            s.play_row(i);
        }
    })
    .zebra(true)
    .build(s, k)
    .grow(1.0)
    .min_h(0.0)
}

/// The browser's list `N`: "All (n Genres)" over its names. The table finds its state by plain
/// functions, so each list is its own instance of this.
fn browse_column<const N: usize>(s: &State, k: &Kit) -> El {
    let style = TableStyle::from_kit(k);
    let of = s.browser.panes.get(N).map_or("", |p| p.of.as_str());
    let (_, title, plural) = *crate::rows::PANES.iter().find(|(id, ..)| *id == of).unwrap_or(&crate::rows::PANES[0]);
    fn values<const N: usize>(s: &State) -> &[String] {
        s.browser.panes.get(N).map_or(&[], |p| p.values.as_slice())
    }
    Table::new(|s: &State| &s.table_panes[N], |s: &mut State| &mut s.table_panes[N], |s: &State| values::<N>(s).len() + 1, |s: &State, i| browse_id(values::<N>(s), i))
        .name(title)
        .column(TableColumn::new("v", title).flex(1.0).resizable(false))
        .cell(move |s: &State, i, _| {
            let list = values::<N>(s);
            if i == 0 {
                let n = list.len();
                Cell::text(format!("All ({n} {})", if n == 1 { title } else { plural })).color(style.text)
            } else {
                Cell::text(list[i - 1].clone())
            }
        })
        .on_select(move |s: &mut State, id, _| {
            let pick = id.strip_prefix('v').map(str::to_string);
            if let Some(p) = s.browser.panes.get_mut(N)
                && p.choice != pick
            {
                p.choice = pick;
                s.table.clear_selection();
                s.refresh();
            }
        })
        .build(s, k)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
}

fn browse_id(list: &[String], i: usize) -> Cow<'_, str> {
    if i == 0 { Cow::Borrowed("all") } else { Cow::Owned(format!("v{}", list[i - 1])) }
}

fn empty(k: &Kit, s: &State) -> El {
    let (title, body) = match s.view {
        View::Music if s.scan.is_some() && s.search.text.is_empty() => ("Importing your music…".to_string(), format!("{} songs so far", s.scanned)),
        View::Albums if s.search.text.is_empty() => ("No albums yet".into(), "Songs with an album in their tags show here by its cover.".into()),
        View::Music if s.search.text.is_empty() => (
            "Your library is empty".into(),
            "Drop a folder of music here, or choose Add Folder to Library from the menu at the top right.".into(),
        ),
        View::Playlist(_) if s.search.text.is_empty() => ("This playlist is empty".into(), "Drag songs here, or right-click songs in Music and choose Add to Playlist.".into()),
        View::Smart(_) if s.search.text.is_empty() => ("Nothing here yet".into(), "This list fills itself as you play and rate songs.".into()),
        View::UserSmart(_) if s.search.text.is_empty() => ("No songs match".into(), "Right-click it in the sidebar and choose Edit Smart Playlist to change its rules.".into()),
        View::UpNext if s.search.text.is_empty() => ("Nothing up next".into(), "Right-click songs and choose Play Next or Add to Up Next.".into()),
        View::Missing if s.search.text.is_empty() => ("No missing files".into(), "Every song's file is where it was.".into()),
        View::Duplicates if s.search.text.is_empty() => ("No duplicates".into(), "No two songs share a name and an artist.".into()),
        _ if s.search_hint.is_some() => ("No matches".into(), format!("That doesn't read as a query yet: {}.", s.search_hint.as_deref().unwrap_or_default())),
        _ => ("No matches".into(), format!("Nothing in {} matches “{}”.", s.view.title(&s.lib, &s.settings.smart), s.search.text.trim())),
    };
    col().key("empty").w_full().grow(1.0).center().gap(6.0).px(40.0)
        .child(icon(&icons::NOTE, 40.0).color(k.c.icon_faint))
        .child(text(title).font(k.ty.body_medium).color(k.c.text_base))
        .child(text(body).font(k.ty.ui).color(k.c.text_muted).wrap().align(Align::Center).max_w(420.0))
}

pub fn view(s: &State, k: &Kit) -> El {
    let mut out = col().key("list-pane").w_full().h_full();
    if s.view == View::Music && s.settings.browser && !s.browser.panes.is_empty() && !s.lib.tracks.is_empty() {
        let lists: [fn(&State, &Kit) -> El; crate::rows::MOST_PANES] = [browse_column::<0>, browse_column::<1>, browse_column::<2>, browse_column::<3>];
        let mut browser = row().key("browser").w_full().h(170.0).gap(1.0).fill(k.c.border_weak)
            .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak);
        for (i, list) in lists.iter().enumerate().take(s.browser.panes.len()) {
            browser = browser.child(col().key(format!("b-{i}")).grow(1.0).min_w(0.0).h_full().fill(k.c.bg_base).child(list(s, k)));
        }
        out = out.child(browser);
    }
    if s.rows.is_empty() {
        return out.child(empty(k, s));
    }
    if s.view == View::Albums {
        if s.albums.is_empty() {
            return out.child(empty(k, s));
        }
        return out.child(crate::albums::view(s, k));
    }
    out.child(tracks_table(s, k))
}

fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1e9 { format!("{:.2} GB", n / 1e9) } else { format!("{:.1} MB", n / 1e6) }
}

/// "1,234 songs, 3.2 days, 5.12 GB", as iTunes summed up a list.
pub fn summary(ts: &[&Track]) -> String {
    let n = ts.len();
    if n == 0 {
        return String::new();
    }
    let secs: f32 = ts.iter().map(|t| t.duration).sum();
    let size: u64 = ts.iter().map(|t| t.size).sum();
    let time = if secs >= 86400.0 {
        format!("{:.1} days", secs / 86400.0)
    } else if secs >= 3600.0 {
        format!("{:.1} hours", secs / 3600.0)
    } else {
        format!("{} minutes", (secs / 60.0).round())
    };
    let count = thousands(n);
    let mut out = format!("{count} {}, {time}", if n == 1 { "song" } else { "songs" });
    if size > 0 {
        out.push_str(", ");
        out.push_str(&bytes(size));
    }
    out
}

fn thousands(n: usize) -> String {
    let d = n.to_string();
    d.chars().enumerate().fold(String::new(), |mut out, (i, ch)| {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
        out
    })
}

pub fn status_bar(s: &State, k: &Kit) -> El {
    let ids: Vec<TrackId> = if s.view == View::Party { s.party_rows.iter().map(|(e, _)| e.track).collect() } else { s.rows.clone() };
    let ts: Vec<&Track> = ids.iter().filter_map(|&id| s.lib.get(id)).collect();
    let mut middle = summary(&ts);
    if s.scan.is_some() {
        middle = format!("Importing… {} songs found", s.scanned);
    }
    if let Some(m) = &s.measuring {
        middle = format!("Measuring loudness: {} of {} songs", m.done.load(std::sync::atomic::Ordering::Relaxed), m.total);
    }
    // A search that was meant as a query but doesn't read as one is being taken as words.
    if let Some(hint) = &s.search_hint {
        middle = format!("Not a query yet ({hint}), so searched for as words");
    }
    let repeat_icon = if s.settings.repeat == crate::queue::Repeat::One { &icons::REPEAT_ONE } else { &icons::REPEAT };
    let repeat_tip = match s.settings.repeat {
        crate::queue::Repeat::Off => "Repeat: off",
        crate::queue::Repeat::All => "Repeat: all",
        crate::queue::Repeat::One => "Repeat: one",
    };
    let left = row().key("status-left").gap(2.0).center_y().w(220.0)
        .child(lcd::toggle(k, "new-playlist", &icons::PLUS, false, "New playlist (Ctrl+N)", |s: &mut State| crate::sidebar::new_playlist(s, Vec::new())))
        .child(lcd::toggle(k, "shuffle", &icons::SHUFFLE, s.settings.shuffle, "Shuffle", |s: &mut State| s.toggle_shuffle()))
        .child(lcd::toggle(k, "repeat", repeat_icon, s.settings.repeat != crate::queue::Repeat::Off, repeat_tip, |s: &mut State| {
            s.set_repeat(s.settings.repeat.next());
        }))
        .child(lcd::toggle(k, "artwork", &icons::ARTWORK, s.settings.artwork, "Show artwork", |s: &mut State| {
            s.settings.artwork = !s.settings.artwork;
            s.settings_changed();
        }))
        .child(lcd::toggle(k, "lyrics-toggle", &icons::LYRICS, s.settings.lyrics, "Show lyrics (Ctrl+Y)", |s: &mut State| s.toggle_lyrics()));
    let sleep_tip = if s.sleep.is_some() { "Sleep timer: on" } else { "Sleep timer" };
    let right = row().key("status-right").w(220.0).justify_end().center_y().gap(2.0)
        .child(lcd::toggle(k, "sleep", &icons::MOON, s.sleep.is_some(), sleep_tip, |s: &mut State| s.dialog = Some(crate::dialogs::Dialog::Sleep)))
        .child(lcd::toggle(k, "browse", &icons::BROWSER, s.settings.browser, "Show browser (Ctrl+B)", |s: &mut State| {
            s.settings.browser = !s.settings.browser;
            s.settings_changed();
            s.refresh();
        }));
    row().key("statusbar").w_full().h(34.0).px(8.0).center_y()
        .fill(k.c.page)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_weak)
        .child(left)
        .child(spacer())
        .child(text(middle).key("summary").font(k.ty.text_xsmall).color(k.c.text_muted))
        .child(spacer())
        .child(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_as_days() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_795_046_400), "2026-11-19");
    }

    #[test]
    fn the_summary_reads_like_itunes() {
        let t = |d: f32, size: u64| Track { duration: d, size, ..Track::default() };
        let a = t(200.0, 4_000_000);
        assert_eq!(summary(&[&a]), "1 song, 3 minutes, 4.0 MB");
        let long: Vec<Track> = (0..1500).map(|_| t(240.0, 5_000_000)).collect();
        let refs: Vec<&Track> = long.iter().collect();
        assert_eq!(summary(&refs), "1,500 songs, 4.2 days, 7.50 GB");
    }
}
