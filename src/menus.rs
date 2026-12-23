//! The menus: a right-click on songs, on Party Shuffle's entries or on a playlist in the
//! sidebar, and the app menu at the top right. Importing and exporting playlists live here
//! too.

use std::collections::HashSet;

use rand::seq::SliceRandom;
use rune::{El, FileDialogOptions, PointerPress, Tx};
use rune_kit::{IconButton, IconButtonVariant, Kit, MenuItem, context_menu};

use crate::commands;
use crate::dialogs::Dialog;
use crate::filesdialog::{self, Tool};
use crate::library::TrackId;
use crate::party::Source;
use crate::rows::View;
use crate::settings::Theme;
use crate::{State, icons, partyview, sidebar};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Menu {
    /// Songs in the track list, at the pointer.
    Tracks { at: PointerPress },
    /// Entries in Party Shuffle.
    Party { at: PointerPress },
    /// A source in the sidebar.
    Source { at: PointerPress, view: View },
    /// The menu at the top right.
    App,
    /// One of the pop-up choices (Party Shuffle's, the settings'), by key.
    Pick(&'static str),
    /// A pop-up in the smart playlist editor: rule `0`'s field (`1` 0) or comparison (`1` 1).
    Rule(usize, u8),
}

impl Menu {
    /// The track menu over the first song, for the headless `menu` scene.
    pub fn sample(_: &State) -> Menu {
        Menu::Tracks { at: PointerPress { x: 520.0, y: 330.0 } }
    }
}

fn close(s: &mut State) {
    s.menu = None;
}

fn point(s: &State, f: fn(&Menu) -> Option<PointerPress>) -> Option<PointerPress> {
    s.menu.as_ref().and_then(f)
}

/// Wraps the track list (or Party Shuffle) in its right-click menu.
pub fn wrap(s: &State, k: &Kit, pane: El, layer: &mut Vec<El>) -> El {
    if s.view == View::Party {
        let at = point(s, |m| if let Menu::Party { at } = m { Some(*at) } else { None });
        return party_menu(s, k, pane, at, layer);
    }
    let at = point(s, |m| if let Menu::Tracks { at } = m { Some(*at) } else { None });
    let sel = s.selected_tracks();
    let n = sel.len();
    let songs = if n == 1 { "Song".to_string() } else { format!("{n} Songs") };
    let mut m = context_menu("track-menu", pane, at)
        .min_width(250.0)
        .item(MenuItem::new("Play").on_select(|s: &mut State| {
            close(s);
            if let Some(&i) = s.selected_rows().first() {
                s.play_row(i);
            }
        }))
        .item(MenuItem::new("Play Next").on_select(|s: &mut State| {
            close(s);
            let ids = s.selected_tracks();
            s.play_next(&ids);
        }))
        .item(MenuItem::new("Add to Up Next").on_select(|s: &mut State| {
            close(s);
            let ids = s.selected_tracks();
            s.add_up_next(&ids);
        }))
        .separator()
        .item(MenuItem::new("Play Next in Party Shuffle").on_select(|s: &mut State| {
            close(s);
            let ids = s.selected_tracks();
            s.party_play_next(&ids);
        }))
        .item(MenuItem::new("Add to Party Shuffle").on_select(|s: &mut State| {
            close(s);
            let ids = s.selected_tracks();
            s.party_add(&ids);
        }))
        .separator()
        .group_label("Add to Playlist")
        .item(MenuItem::new("New Playlist from Selection").on_select(|s: &mut State| {
            close(s);
            let ids = s.selected_tracks();
            sidebar::new_playlist(s, ids);
        }));
    for p in &s.lib.playlists {
        if s.view == View::Playlist(p.id) {
            continue;
        }
        let id = p.id;
        m = m.item(MenuItem::new(p.name.clone()).on_select(move |s: &mut State| {
            close(s);
            let ids = s.selected_tracks();
            add_to_playlist(s, id, &ids);
        }));
    }
    m = m.separator();
    // For the first song selected, as in other players.
    if let Some(t) = sel.first().and_then(|&id| s.lib.get(id)) {
        let (artist, album, by) = (t.artist.clone(), t.album.clone(), t.album_artist_or_artist().to_string());
        m = m
            .item(MenuItem::new("Show This Artist").disabled(artist.is_empty()).on_select(move |s: &mut State| crate::albums::show_artist(s, &artist)))
            .item(MenuItem::new("Show This Album").disabled(album.is_empty()).on_select(move |s: &mut State| crate::albums::show_album(s, &album, &by)))
            .separator();
    }
    if s.settings.commands.iter().any(|c| !c.name.trim().is_empty()) {
        for c in s.settings.commands.iter().filter(|c| !c.name.trim().is_empty()) {
            let line = c.line.clone();
            m = m.item(MenuItem::new(c.name.clone()).disabled(n == 0).on_select_tx(move |s: &mut State, tx: &mut Tx| {
                close(s);
                run_command(s, &line, tx);
            }));
        }
        m = m.separator();
    }
    m = m
        .item(MenuItem::new("Get Info").shortcut("Ctrl+I").on_select(|s: &mut State| {
            close(s);
            crate::info::open(s);
        }))
        .item(MenuItem::new("Reload Tags from Files").disabled(n == 0).on_select(|s: &mut State| {
            close(s);
            reload_selected_tags(s);
        }))
        .item(MenuItem::new("Rename Files…").disabled(n == 0).on_select(|s: &mut State| filesdialog::open(s, Tool::Rename)))
        .item(MenuItem::new("Tags from File Names…").disabled(n == 0).on_select(|s: &mut State| filesdialog::open(s, Tool::FromNames)))
        .item(MenuItem::new("Number Tracks…").disabled(n == 0).on_select(|s: &mut State| filesdialog::open(s, Tool::Number)))
        .item(MenuItem::new("Measure Loudness").disabled(n == 0 || s.measuring.is_some()).on_select(|s: &mut State| {
            close(s);
            let ids = s.selected_tracks();
            s.measure(&ids);
        }))
        .item(MenuItem::new("Show in File Manager").disabled(n != 1).on_select(|s: &mut State| {
            close(s);
            show_file(s);
        }))
        .separator();
    m = match s.view {
        View::Playlist(id) => m.item(MenuItem::new(format!("Remove {songs} from Playlist")).on_select(move |s: &mut State| {
            close(s);
            remove_from_playlist(s, id);
        })),
        View::UpNext => m.item(MenuItem::new(format!("Remove {songs} from Up Next")).on_select(|s: &mut State| {
            close(s);
            remove_from_up_next(s);
        })),
        _ => m.item(MenuItem::new(format!("Remove {songs} from Library…")).danger(true).on_select(|s: &mut State| {
            close(s);
            s.dialog = Some(Dialog::ConfirmRemove(s.selected_tracks()));
        })),
    };
    fill(m.on_close(close).build(k, layer))
}

/// Runs one of the user's commands on each song selected.
fn run_command(s: &mut State, line: &str, tx: &mut Tx) {
    let ids = s.selected_tracks();
    let result = {
        let cx = crate::tags::Ctx::new(&s.lib);
        ids.iter().take(commands::MOST).filter_map(|&id| s.lib.get(id)).try_for_each(|t| match commands::fill(line, t, &cx)? {
            commands::Run::Open(url) => tx.open_url(&url).map_err(|e| e.to_string()),
            commands::Run::Program(args) => commands::start(&args),
        })
    };
    if let Err(e) = result {
        s.notice = Some(format!("That command didn't work: {e}"));
        s.dialog = Some(Dialog::Notice(format!("That command didn't work: {e}\n\n{line}")));
    } else if ids.len() > commands::MOST {
        s.notice = Some(format!("Ran on the first {} songs selected.", commands::MOST));
    }
}

/// A context menu's trigger wraps its pane in a row of its own; it fills where the pane did.
fn fill(trigger: El) -> El {
    trigger.w_full().h_full().min_h(0.0).min_w(0.0)
}

/// Reads the selected songs' tags again from their files, for edits made outside the app.
fn reload_selected_tags(s: &mut State) {
    let ids: Vec<TrackId> = if s.view == View::Party {
        let sel = partyview::selected(s);
        s.party_rows.iter().filter(|(e, _)| sel.contains(&e.serial)).map(|(e, _)| e.track).collect()
    } else {
        s.selected_tracks()
    };
    let paths: Vec<_> = ids.iter().filter_map(|&id| s.lib.get(id)).map(|t| t.path.clone()).collect();
    s.reload_tags(paths);
}

/// Shows the selected song's file in the file manager.
pub fn show_file(s: &mut State) {
    let first = if s.view == View::Party {
        let sel = partyview::selected(s);
        s.party_rows.iter().find(|(e, _)| sel.contains(&e.serial)).map(|(e, _)| e.track)
    } else {
        s.selected_tracks().first().copied()
    };
    let Some(t) = first.and_then(|id| s.lib.get(id)) else { return };
    if !t.path.exists() {
        s.notice = Some(format!("“{}” is missing: {} isn't there.", t.title, t.path.display()));
        return;
    }
    if let Err(e) = crate::desktop::show_in_folder(&t.path) {
        s.notice = Some(format!("Couldn't show the file: {e}"));
    }
}

/// The keys of the rows selected.
fn selected_keys(s: &State) -> HashSet<String> {
    s.selected_rows().into_iter().map(|i| s.row_keys[i].clone()).collect()
}

/// Takes the selected rows out of Up Next, by position, so one of two copies can go.
pub fn remove_from_up_next(s: &mut State) {
    let sel = selected_keys(s);
    crate::rows::remove_keys(&mut s.up_next, &sel);
    s.table.clear_selection();
    s.up_next_changed();
}

pub fn add_to_playlist(s: &mut State, id: u64, ids: &[TrackId]) {
    if let Some(p) = s.lib.playlist_mut(id) {
        p.tracks.extend_from_slice(ids);
        s.changed();
        s.refresh();
    }
}

/// Takes the selected rows out of playlist `id`, by position, so one of two copies can go.
pub fn remove_from_playlist(s: &mut State, id: u64) {
    let sel = selected_keys(s);
    if let Some(p) = s.lib.playlist_mut(id) {
        crate::rows::remove_keys(&mut p.tracks, &sel);
    }
    s.table.clear_selection();
    s.changed();
    s.refresh();
}

fn party_menu(s: &State, k: &Kit, pane: El, at: Option<PointerPress>, layer: &mut Vec<El>) -> El {
    let sel = partyview::selected(s);
    let one = (sel.len() == 1).then(|| *sel.iter().next().expect("one"));
    let upcoming = one.is_some_and(|serial| s.lib.party.upcoming.iter().any(|e| e.serial == serial));
    context_menu("party-menu", pane, at)
        .min_width(250.0)
        .item(MenuItem::new("Play").disabled(one.is_none()).on_select(move |s: &mut State| {
            close(s);
            if let Some(serial) = one {
                s.play_party(serial);
            }
        }))
        .item(MenuItem::new("Play Next").disabled(!upcoming).on_select(move |s: &mut State| {
            close(s);
            if let Some(serial) = one
                && let Some(i) = s.lib.party.upcoming.iter().position(|e| e.serial == serial)
            {
                s.lib.party.shift(serial, -(i as isize));
                s.party_changed();
            }
        }))
        .item(MenuItem::new("Move Up").shortcut("Alt+Up").disabled(!upcoming).on_select(move |s: &mut State| {
            close(s);
            if let Some(serial) = one && s.lib.party.shift(serial, -1) {
                s.party_changed();
            }
        }))
        .item(MenuItem::new("Move Down").shortcut("Alt+Down").disabled(!upcoming).on_select(move |s: &mut State| {
            close(s);
            if let Some(serial) = one && s.lib.party.shift(serial, 1) {
                s.party_changed();
            }
        }))
        .separator()
        .item(MenuItem::new("Get Info").shortcut("Ctrl+I").on_select(|s: &mut State| {
            close(s);
            crate::info::open(s);
        }))
        .item(MenuItem::new("Reload Tags from Files").disabled(sel.is_empty()).on_select(|s: &mut State| {
            close(s);
            reload_selected_tags(s);
        }))
        .item(MenuItem::new("Show in File Manager").disabled(one.is_none()).on_select(|s: &mut State| {
            close(s);
            show_file(s);
        }))
        .separator()
        .item(MenuItem::new("Remove from Party Shuffle").shortcut("Delete").on_select(|s: &mut State| {
            close(s);
            let sel = partyview::selected(s);
            s.party_remove(&sel);
            s.table_party.clear_selection();
        }))
        .on_close(close)
        .build(k, layer)
        .w_full()
        .h_full()
        .min_h(0.0)
}

/// The right-click menu on a sidebar source.
pub fn source_menu(s: &State, k: &Kit, list: El, layer: &mut Vec<El>) -> El {
    let (at, view) = match s.menu {
        Some(Menu::Source { at, view }) => (Some(at), Some(view)),
        _ => (None, None),
    };
    let mut m = context_menu("source-menu", list, at).item(MenuItem::new("Play").on_select(move |s: &mut State| {
        close(s);
        if let Some(v) = view {
            s.select_view(v);
            if v == View::Party {
                s.start_party();
            } else {
                s.play_row(0);
            }
        }
    }));
    let party_source = match view {
        Some(View::Playlist(id)) => Some(Source::Playlist(id)),
        Some(View::Smart(sm)) => Some(Source::Smart(sm)),
        Some(View::UserSmart(id)) => Some(Source::UserSmart(id)),
        _ => None,
    };
    if let Some(src) = party_source {
        let used = s.lib.party.source == src;
        m = m.item(MenuItem::new("Use for Party Shuffle").checked(used).on_select(move |s: &mut State| {
            close(s);
            s.party_source(if used { Source::Library } else { src });
        }));
    }
    if let Some(v @ (View::Playlist(_) | View::Smart(_) | View::UserSmart(_))) = view {
        m = m.item(MenuItem::new("Export Playlist…").on_select_tx(move |s: &mut State, tx: &mut Tx| {
            close(s);
            export_playlist(s, v, tx);
        })).item(MenuItem::new("Copy Songs to Folder…").on_select_tx(move |s: &mut State, tx: &mut Tx| {
            close(s);
            copy_to_folder(s, v, tx);
        }));
    }
    if let Some(View::Playlist(id)) = view {
        m = m
            .separator()
            .item(MenuItem::new("Rename").on_select(move |s: &mut State| {
                close(s);
                sidebar::start_rename(s, id);
            }))
            .item(MenuItem::new("Shuffle Its Order").on_select(move |s: &mut State| {
                close(s);
                if let Some(p) = s.lib.playlist_mut(id) {
                    p.tracks.shuffle(&mut s.rng);
                }
                s.changed();
                s.refresh();
            }))
            .item(MenuItem::new("Remove Duplicates").on_select(move |s: &mut State| {
                close(s);
                if let Some(p) = s.lib.playlist_mut(id) {
                    let before = p.tracks.len();
                    let mut seen = HashSet::new();
                    p.tracks.retain(|t| seen.insert(*t));
                    let gone = before - p.tracks.len();
                    s.notice = Some(match gone {
                        0 => format!("“{}” has no song twice.", p.name),
                        n => format!("Took {n} repeated {} out of “{}”.", if n == 1 { "song" } else { "songs" }, p.name),
                    });
                }
                s.changed();
                s.refresh();
            }))
            .item(MenuItem::new("Delete Playlist").danger(true).on_select(move |s: &mut State| {
                close(s);
                sidebar::delete_playlist(s, id);
            }));
    }
    if let Some(View::UserSmart(id)) = view {
        m = m
            .separator()
            .item(MenuItem::new("Edit Smart Playlist…").on_select(move |s: &mut State| {
                close(s);
                crate::smartedit::open_edit(s, id);
            }))
            .item(MenuItem::new("Delete Playlist").danger(true).on_select(move |s: &mut State| {
                close(s);
                sidebar::delete_smart(s, id);
            }));
    }
    if view == Some(View::UpNext) {
        m = m.item(MenuItem::new("Clear Up Next").on_select(|s: &mut State| {
            close(s);
            s.up_next.clear();
            s.up_next_changed();
        }));
    }
    if view == Some(View::Party) {
        m = m.item(MenuItem::new("Refresh").on_select(|s: &mut State| {
            close(s);
            s.party_refresh();
        }));
    }
    fill(m.on_close(close).build(k, layer))
}

/// Moves the rows selected up or down one in a playlist or Up Next, keeping them selected.
pub fn move_rows(s: &mut State, down: bool) {
    // Only in the list's own order, unnarrowed, does a row have a place to move from.
    if s.table.sort().is_some() || !s.search.text.trim().is_empty() {
        return;
    }
    let mut sel = s.selected_rows();
    let list = match s.view {
        View::Playlist(id) => match s.lib.playlist_mut(id) {
            Some(p) => &mut p.tracks,
            None => return,
        },
        View::UpNext => &mut s.up_next,
        _ => return,
    };
    if sel.is_empty() || list.len() != s.rows.len() || if down { sel.last() == Some(&(list.len() - 1)) } else { sel[0] == 0 } {
        return;
    }
    if down {
        for i in sel.iter_mut().rev() {
            list.swap(*i, *i + 1);
            *i += 1;
        }
    } else {
        for i in &mut sel {
            list.swap(*i, *i - 1);
            *i -= 1;
        }
    }
    s.changed();
    s.refresh();
    if s.view == View::UpNext {
        s.sync_preload();
    }
    // Which copy of a song a key means can change as copies pass each other.
    if s.selected_rows() != sel
        && let Some(key) = s.row_keys.get(sel[0]).cloned()
    {
        s.table.select(key);
    }
}

/// Copies a playlist's songs into a folder the user picks, numbered in order, on a worker.
fn copy_to_folder(s: &mut State, view: View, tx: &mut Tx) {
    let name = view.title(&s.lib, &s.settings.smart);
    let songs: Vec<_> = crate::rows::source(&s.lib, view, &s.extra()).into_iter().filter_map(|id| s.lib.get(id)).map(|t| {
        (t.path.clone(), if t.artist.is_empty() { t.title.clone() } else { format!("{} - {}", t.artist, t.title) })
    }).collect();
    let options = FileDialogOptions { title: format!("Copy “{name}” to Folder"), ..Default::default() };
    tx.open_folder(options, move |s: &mut State, result, _| match result {
        Ok(Some(dir)) => {
            let (Some(wake), jobs) = (s.waker.clone(), s.jobs.clone()) else { return };
            s.notice = Some(format!("Copying {} songs to {}…", songs.len(), dir.display()));
            let (songs, name) = (songs.clone(), name.clone());
            let _ = rune::task::spawn("stereo-copy", move || {
                let (n, failed) = crate::filetools::export(&songs, &name, &dir);
                let _ = jobs.send(crate::Job::Copied(n, dir, failed));
                wake();
            });
        }
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("Couldn't open the folder chooser: {e}")),
    });
}

/// Writes a playlist's songs, in the order they show, to an M3U or XSPF file the user names.
pub fn export_playlist(s: &mut State, view: View, tx: &mut Tx) {
    let ids = crate::rows::source(&s.lib, view, &s.extra());
    let name = view.title(&s.lib, &s.settings.smart);
    let text = crate::m3u::write(&s.lib, &ids);
    let options = FileDialogOptions { title: "Export Playlist".into(), file_name: Some(format!("{name}.m3u8")), ..Default::default() }.filter("Playlists", &["m3u8", "m3u", "xspf"]);
    let xspf = crate::m3u::write_xspf(&s.lib, &ids, &name);
    tx.save_file(options, move |s: &mut State, result, _| match result {
        Ok(Some(path)) => {
            let as_xspf = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xspf"));
            if let Err(e) = std::fs::write(&path, if as_xspf { &xspf } else { &text }) {
                s.notice = Some(format!("Couldn't write {}: {e}", path.display()));
            }
        }
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("Couldn't open the file chooser: {e}")),
    });
}

/// Reads an M3U, PLS or XSPF file into a new playlist named after it; songs not yet in the library are
/// read in and join it.
pub fn import_playlist(_: &mut State, tx: &mut Tx) {
    let options = FileDialogOptions { title: "Import Playlist".into(), ..Default::default() }.filter("Playlists", &["m3u8", "m3u", "pls", "xspf"]);
    tx.open_file(options, |s: &mut State, result, _| match result {
        Ok(Some(path)) => match std::fs::read(&path) {
            Ok(bytes) => {
                let text = crate::m3u::decode(&bytes);
                let files: Vec<_> = crate::m3u::read_any(&text, path.parent().unwrap_or(std::path::Path::new("/"))).into_iter().filter(|p| crate::library::is_audio(p)).collect();
                let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| s.lib.untitled());
                let id = s.lib.new_playlist(&name, Vec::new());
                s.changed();
                let missing = files.iter().filter(|p| !p.exists()).count();
                s.import_into(id, files.into_iter().filter(|p| p.exists()).collect());
                if missing > 0 {
                    s.notice = Some(format!("{missing} songs in “{name}” weren't found."));
                }
                s.select_view(View::Playlist(id));
            }
            Err(e) => s.notice = Some(format!("Couldn't read {}: {e}", path.display())),
        },
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("Couldn't open the file chooser: {e}")),
    });
}

pub fn add_folder(_: &mut State, tx: &mut Tx) {
    let options = FileDialogOptions { title: "Add Folder to Library".into(), directory: crate::library::music_dir(), ..Default::default() };
    tx.open_folder(options, |s: &mut State, result, _| match result {
        Ok(Some(dir)) => s.import(vec![dir]),
        Ok(None) => {}
        Err(e) => s.notice = Some(format!("Couldn't open the folder chooser ({e}). Drop a folder on the window, or run `stereo <folder>`.")),
    });
}

pub fn app_menu(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let open = s.menu == Some(Menu::App);
    let theme = |label: &str, t: Theme| {
        MenuItem::new(label).checked(s.settings.theme == t).on_select(move |s: &mut State| {
            close(s);
            s.settings.theme = t;
            s.settings_changed();
        })
    };
    let trigger = IconButton::new(&icons::MENU).variant(IconButtonVariant::Ghost).label("Menu").help("Menu")
        .expanded(open).on_press(|s: &mut State| s.menu = if s.menu == Some(Menu::App) { None } else { Some(Menu::App) })
        .build(k).key("app-menu-button");
    rune_kit::Menu::new("app-menu").standard().min_width(240.0).trigger(trigger)
        .item(MenuItem::new("Add Folder to Library…").icon(&icons::FOLDER).shortcut("Ctrl+O").on_select_tx(|s: &mut State, tx: &mut Tx| {
            close(s);
            add_folder(s, tx);
        }))
        .item(MenuItem::new("Check Folders for New Songs").disabled(s.lib.folders.is_empty() || s.scan.is_some()).on_select(|s: &mut State| {
            close(s);
            s.rescan();
        }))
        .item(MenuItem::new("Reload Tags from Files").disabled(s.lib.tracks.is_empty()).on_select(|s: &mut State| {
            close(s);
            let paths = s.lib.tracks.iter().map(|t| t.path.clone()).collect();
            s.reload_tags(paths);
        }))
        .item(MenuItem::new("New Playlist").shortcut("Ctrl+N").on_select(|s: &mut State| {
            close(s);
            sidebar::new_playlist(s, Vec::new());
        }))
        .item(MenuItem::new("New Smart Playlist…").shortcut("Ctrl+Alt+N").on_select(|s: &mut State| {
            close(s);
            crate::smartedit::open_new(s);
        }))
        .item(MenuItem::new("Save Search as Smart Playlist…").disabled(s.search.text.trim().is_empty()).on_select(crate::smartedit::open_search))
        .item(MenuItem::new("Import Playlist…").on_select_tx(|s: &mut State, tx: &mut Tx| {
            close(s);
            import_playlist(s, tx);
        }))
        .separator()
        .item(MenuItem::new("Find Missing Files").disabled(s.checking || s.lib.tracks.is_empty()).on_select(|s: &mut State| {
            close(s);
            s.find_missing();
        }))
        .item(match &s.measuring {
            Some(_) => MenuItem::new("Stop Measuring Loudness").on_select(|s: &mut State| {
                close(s);
                s.stop_measuring();
            }),
            None => MenuItem::new("Measure Loudness of All Songs").disabled(s.lib.tracks.is_empty()).on_select(|s: &mut State| {
                close(s);
                let ids: Vec<TrackId> = s.lib.tracks.iter().map(|t| t.id).collect();
                s.measure(&ids);
            }),
        })
        .item(MenuItem::new("Show Duplicates").on_select(|s: &mut State| {
            close(s);
            s.select_view(View::Duplicates);
        }))
        .item({
            let i = MenuItem::new("Show Up Next").icon(&icons::UP_NEXT).on_select(|s: &mut State| {
                close(s);
                s.select_view(View::UpNext);
            });
            if s.up_next.is_empty() { i } else { i.badge(s.up_next.len().to_string()) }
        })
        .item(MenuItem::new(match s.sleep_left() {
            Some(d) => format!("Sleep Timer ({} min)", d.as_secs().div_ceil(60)),
            None if s.sleep.is_some() => "Sleep Timer (on)".into(),
            None => "Sleep Timer…".into(),
        }).icon(&icons::MOON).on_select(|s: &mut State| {
            close(s);
            s.dialog = Some(Dialog::Sleep);
        }))
        .separator()
        .item(MenuItem::new("Show Browser").checked(s.settings.browser).shortcut("Ctrl+B").on_select(|s: &mut State| {
            close(s);
            s.settings.browser = !s.settings.browser;
            s.settings_changed();
            s.refresh();
        }))
        .item(MenuItem::new("Show Artwork").checked(s.settings.artwork).shortcut("Ctrl+G").on_select(|s: &mut State| {
            close(s);
            s.settings.artwork = !s.settings.artwork;
            s.settings_changed();
        }))
        .item(MenuItem::new("Show Lyrics").checked(s.settings.lyrics).shortcut("Ctrl+Y").on_select(|s: &mut State| {
            close(s);
            s.toggle_lyrics();
        }))
        .item(MenuItem::new("Bookmarks…").shortcut("Ctrl+D").disabled(s.now.is_none()).on_select(crate::dialogs::open_bookmarks))
        .item(MenuItem::new("Go to Current Song").shortcut("Ctrl+L").disabled(s.now.is_none()).on_select_tx(|s: &mut State, tx: &mut Tx| {
            close(s);
            s.reveal_now(tx);
        }))
        .separator()
        .group_label("Appearance")
        .item(theme("Match System", Theme::System))
        .item(theme("Light", Theme::Light))
        .item(theme("Dark", Theme::Dark))
        .separator()
        .item(MenuItem::new("Settings…").icon(&icons::GEAR).shortcut("Ctrl+,").on_select(|s: &mut State| {
            close(s);
            crate::prefs::open(s, crate::prefs::Tab::General);
        }))
        .item(MenuItem::new("Keyboard Shortcuts").on_select(|s: &mut State| {
            close(s);
            s.dialog = Some(Dialog::Shortcuts);
        }))
        .item(MenuItem::new("About Stereo").on_select(|s: &mut State| {
            close(s);
            s.dialog = Some(Dialog::About);
        }))
        .open(open)
        .on_close(close)
        .build(k, layer)
}
