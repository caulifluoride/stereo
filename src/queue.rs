//! What plays next outside Party Shuffle: the list a song was started from, in the order it
//! showed (or shuffled, one of several ways), with repeat off, all or one.

use rand::{Rng, RngExt};
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};

use std::collections::HashMap;

use crate::library::{Library, TrackId};
use crate::party::{Candidate, Lean, weight};
use crate::tags::fold;

/// What Shuffle does with the order.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum ShuffleBy {
    #[default]
    Songs,
    /// Higher-rated songs tend to come sooner.
    Rated,
    /// Songs played less tend to come sooner.
    Unplayed,
    /// Whole albums in a random order, each played through in its own.
    Albums,
}

/// A way of shuffling, and the library to weigh songs by.
#[derive(Clone, Copy)]
pub struct Mixer<'a> {
    pub by: ShuffleBy,
    pub lib: &'a Library,
}

impl Mixer<'_> {
    /// The songs after `now` in `list`, then those before it, in the order they'll play.
    fn mix(&self, now: Option<TrackId>, after: &[TrackId], before: &[TrackId], rng: &mut impl Rng) -> Vec<TrackId> {
        let mut rest: Vec<TrackId> = after.iter().chain(before).copied().collect();
        let lean = Lean { rated: self.by == ShuffleBy::Rated, unplayed: self.by == ShuffleBy::Unplayed };
        match self.by {
            ShuffleBy::Songs => rest.shuffle(rng),
            ShuffleBy::Rated | ShuffleBy::Unplayed => {
                // Efraimidis and Spirakis' weighted shuffle: the likelier a song, the smaller
                // its key tends to be.
                let mut keyed: Vec<(f64, TrackId)> = rest
                    .into_iter()
                    .map(|id| {
                        let c = self.lib.get(id).map(|t| Candidate { id, rating: t.rating, plays: t.plays, artist: 0 }).unwrap_or_default();
                        let u: f64 = rng.random_range(f64::MIN_POSITIVE..1.0);
                        (-u.ln() / weight(&c, lean), id)
                    })
                    .collect();
                keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
                return keyed.into_iter().map(|(_, id)| id).collect();
            }
            ShuffleBy::Albums => {
                let album = |id: TrackId| self.lib.get(id).filter(|t| !t.album.is_empty()).map(|t| (fold(&t.album), fold(t.album_artist_or_artist())));
                let mut out = Vec::new();
                let mut albums: Vec<Vec<TrackId>> = Vec::new();
                let mut place = HashMap::new();
                let playing = now.and_then(album);
                for &id in after {
                    let a = album(id);
                    if a.is_some() && a == playing {
                        // The rest of the album playing comes first.
                        out.push(id);
                    } else {
                        group(&mut albums, &mut place, a, id);
                    }
                }
                for &id in before {
                    group(&mut albums, &mut place, album(id), id);
                }
                albums.shuffle(rng);
                out.extend(albums.into_iter().flatten());
                return out;
            }
        }
        rest
    }
}

/// Puts a song with the others of its album; one without an album stands alone.
fn group(albums: &mut Vec<Vec<TrackId>>, place: &mut HashMap<(String, String), usize>, album: Option<(String, String)>, id: TrackId) {
    let Some(a) = album else { return albums.push(vec![id]) };
    let i = *place.entry(a).or_insert_with(|| {
        albums.push(Vec::new());
        albums.len() - 1
    });
    albums[i].push(id);
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub fn next(self) -> Repeat {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queue {
    /// The list as it showed when a song in it was started.
    pub list: Vec<TrackId>,
    /// The order it plays in: `list`, or `list` shuffled with the started song first.
    pub order: Vec<TrackId>,
    pub pos: usize,
}

impl Queue {
    pub fn start(list: Vec<TrackId>, at: usize, shuffle: Option<Mixer>, rng: &mut impl Rng) -> Queue {
        let mut q = Queue { order: list.clone(), list, pos: at };
        if let Some(m) = shuffle {
            q.shuffle(m, rng);
        }
        q
    }

    pub fn current(&self) -> Option<TrackId> {
        self.order.get(self.pos).copied()
    }

    /// Shuffles what's left around the song playing, which stays first.
    pub fn shuffle(&mut self, how: Mixer, rng: &mut impl Rng) {
        let now = self.current();
        let at = if self.order == self.list { Some(self.pos) } else { now.and_then(|n| self.list.iter().position(|&t| t == n)) };
        let (before, after) = match at.filter(|&i| i < self.list.len()) {
            Some(i) => (&self.list[..i], &self.list[i + 1..]),
            None => (&[][..], &self.list[..]),
        };
        self.order = now.into_iter().chain(how.mix(now, after, before, rng)).collect();
        self.pos = 0;
    }

    /// Back to the list's own order, still on the song playing.
    pub fn unshuffle(&mut self) {
        let now = self.current();
        self.order = self.list.clone();
        self.pos = now.and_then(|n| self.order.iter().position(|&t| t == n)).unwrap_or(0);
    }

    /// The song after this one. `ended` is true when the song played to its end, where repeat
    /// one plays it again; a press of Next moves on regardless.
    pub fn next(&mut self, repeat: Repeat, ended: bool) -> Option<TrackId> {
        if self.order.is_empty() {
            return None;
        }
        if ended && repeat == Repeat::One {
            return self.current();
        }
        if self.pos + 1 < self.order.len() {
            self.pos += 1;
        } else if repeat == Repeat::Off && ended {
            return None;
        } else {
            self.pos = 0;
        }
        self.current()
    }

    /// What [`Queue::next`] would give for a song playing to its end, without moving on.
    pub fn peek(&self, repeat: Repeat) -> Option<TrackId> {
        self.clone().next(repeat, true)
    }

    pub fn prev(&mut self, repeat: Repeat) -> Option<TrackId> {
        if self.order.is_empty() {
            return None;
        }
        if self.pos > 0 {
            self.pos -= 1;
        } else if repeat != Repeat::Off {
            self.pos = self.order.len() - 1;
        }
        self.current()
    }

    /// Drops songs that left the library.
    pub fn retain(&mut self, keep: impl Fn(TrackId) -> bool) {
        let now = self.current();
        self.list.retain(|&t| keep(t));
        self.order.retain(|&t| keep(t));
        self.pos = now.and_then(|n| self.order.iter().position(|&t| t == n)).unwrap_or(0).min(self.order.len().saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    use super::*;

    #[test]
    fn plays_through_and_stops_or_wraps() {
        let mut rng = StdRng::seed_from_u64(1);
        let mut q = Queue::start(vec![1, 2, 3], 1, None, &mut rng);
        assert_eq!(q.current(), Some(2));
        assert_eq!(q.next(Repeat::Off, true), Some(3));
        assert_eq!(q.next(Repeat::Off, true), None);
        assert_eq!(q.next(Repeat::All, true), Some(1));
        assert_eq!(q.next(Repeat::One, true), Some(1));
        assert_eq!(q.next(Repeat::One, false), Some(2));
        assert_eq!(q.prev(Repeat::Off), Some(1));
        assert_eq!(q.prev(Repeat::Off), Some(1));
        assert_eq!(q.prev(Repeat::All), Some(3));
        assert_eq!(q.peek(Repeat::Off), None);
        assert_eq!(q.peek(Repeat::All), Some(1));
        assert_eq!(q.peek(Repeat::One), Some(3));
        assert_eq!(q.current(), Some(3));
    }

    #[test]
    fn shuffle_keeps_the_started_song_first_and_every_song_once() {
        let mut rng = StdRng::seed_from_u64(2);
        let list: Vec<TrackId> = (1..=50).collect();
        let lib = Library::default();
        let mut q = Queue::start(list.clone(), 9, Some(Mixer { by: ShuffleBy::Songs, lib: &lib }), &mut rng);
        assert_eq!(q.current(), Some(10));
        let mut sorted = q.order.clone();
        sorted.sort();
        assert_eq!(sorted, list);
        assert_ne!(q.order, list);
        q.next(Repeat::Off, true);
        let now = q.current();
        q.unshuffle();
        assert_eq!(q.current(), now);
        assert_eq!(q.order, list);
    }

    #[test]
    fn shuffles_can_lean_or_keep_albums_whole() {
        use crate::library::Track;
        let mut rng = StdRng::seed_from_u64(5);
        let mut lib = Library::default();
        let ids: Vec<TrackId> = (0..40u32)
            .map(|i| {
                let t = Track { path: format!("/{i}").into(), album: format!("Album {}", i / 4), artist: "A".into(), rating: if i % 2 == 0 { 5 } else { 1 }, ..Track::default() };
                lib.add(t).unwrap()
            })
            .collect();
        // Started from the second song of the first album.
        let q = Queue::start(ids.clone(), 1, Some(Mixer { by: ShuffleBy::Albums, lib: &lib }), &mut rng);
        assert_eq!(q.order[..3], ids[1..4], "the album playing carries on");
        let mut sorted = q.order.clone();
        sorted.sort();
        assert_eq!(sorted, ids, "every song once");
        let rest: Vec<TrackId> = q.order[3..].iter().copied().filter(|&t| t != ids[0]).collect();
        for album in rest.chunks(4) {
            let i = ids.iter().position(|&t| t == album[0]).unwrap();
            assert_eq!(album, &ids[i..i + 4], "albums play through in order");
        }
        let mut early = 0;
        for _ in 0..200 {
            let q = Queue::start(ids.clone(), 0, Some(Mixer { by: ShuffleBy::Rated, lib: &lib }), &mut rng);
            early += q.order[1..11].iter().filter(|&&t| lib.get(t).unwrap().rating == 5).count();
        }
        assert!(early > 1500, "well-rated songs come sooner: {early} of 2000");
    }

    #[test]
    fn removed_songs_leave_the_queue_and_it_stays_on_the_current_one() {
        let mut rng = StdRng::seed_from_u64(3);
        let mut q = Queue::start(vec![1, 2, 3, 4], 2, None, &mut rng);
        q.retain(|t| t != 1);
        assert_eq!(q.current(), Some(3));
        q.retain(|t| t != 3);
        assert!(q.current().is_some());
    }
}
