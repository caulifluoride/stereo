//! Scrobbling: telling Last.fm and ListenBrainz what's playing and what played. A song counts
//! once it's longer than 30 seconds and has played half its length or four minutes, the rule
//! both services ask for. Requests go out on a worker thread; scrobbles that fail (offline, a
//! service down) wait there and go out again with the next one, or a minute later. Those
//! waiting are kept in `scrobbles.json` beside the library, so they outlast a restart; one a
//! service refuses outright is dropped.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::library::Track;
use crate::settings::Settings;
use crate::{Job, net};

const LASTFM: &str = "https://ws.audioscrobbler.com/2.0/";
const LISTENBRAINZ: &str = "https://api.listenbrainz.org/1/submit-listens";

/// Whether `pos` seconds into a song `len` long it has played enough to scrobble.
pub fn due(pos: f32, len: f32) -> bool {
    len > 30.0 && (pos >= len / 2.0 || pos >= 240.0)
}

/// Where to send: the Last.fm session and the ListenBrainz token, whichever are set up.
#[derive(Clone, Debug, Default)]
struct To {
    lastfm: Option<(String, String, String)>,
    listenbrainz: Option<String>,
}

impl To {
    fn from(s: &Settings) -> To {
        let f = &s.lastfm;
        To {
            lastfm: f.session.clone().filter(|_| !f.api_key.is_empty() && !f.secret.is_empty()).map(|sk| (f.api_key.clone(), f.secret.clone(), sk)),
            listenbrainz: Some(s.listenbrainz.trim().to_string()).filter(|t| !t.is_empty()),
        }
    }

    fn any(&self) -> bool {
        self.lastfm.is_some() || self.listenbrainz.is_some()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Song {
    artist: String,
    title: String,
    album: String,
    album_artist: String,
    duration: f32,
    track_no: Option<u32>,
}

impl Song {
    fn of(t: &Track) -> Song {
        Song {
            artist: t.artist.clone(),
            title: t.title.clone(),
            album: t.album.clone(),
            album_artist: t.album_artist.clone(),
            duration: t.duration,
            track_no: t.track_no,
        }
    }
}

/// A scrobble to send, and the services still to take it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Waiting {
    song: Song,
    /// When it started, in Unix seconds.
    at: u64,
    lastfm: bool,
    listenbrainz: bool,
}

/// The most scrobbles kept waiting: weeks of listening.
const MOST: usize = 5000;

/// Why a service didn't take a scrobble.
#[derive(Debug, PartialEq)]
enum Refusal {
    /// It may yet: offline, the service is down, or the sign-in needs renewing.
    Later(String),
    /// It never will.
    Never(String),
}

enum Work {
    NowPlaying(To, Song),
    Scrobble(To, Song, u64),
    Login { api_key: String, secret: String, user: String, password: String },
}

pub struct Scrobbler {
    tx: Option<Sender<Work>>,
}

impl Scrobbler {
    pub fn none() -> Scrobbler {
        Scrobbler { tx: None }
    }

    /// The worker, reporting results through `jobs`. Scrobbles left waiting last time go out
    /// to the services set up in `s`.
    pub fn start(s: &Settings, jobs: Sender<Job>, wake: rune::Waker) -> Scrobbler {
        let to = To::from(s);
        let file = crate::library::path().map(|p| p.with_file_name("scrobbles.json"));
        let (tx, rx) = channel();
        let ok = std::thread::Builder::new().name("stereo-scrobble".into()).spawn(move || run(rx, to, file, jobs, wake)).is_ok();
        Scrobbler { tx: ok.then_some(tx) }
    }

    fn send(&self, w: Work) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(w);
        }
    }

    pub fn now_playing(&self, s: &Settings, t: &Track) {
        let to = To::from(s);
        if to.any() {
            self.send(Work::NowPlaying(to, Song::of(t)));
        }
    }

    /// Scrobbles `t`, which started at Unix second `started`.
    pub fn scrobble(&self, s: &Settings, t: &Track, started: u64) {
        let to = To::from(s);
        // Neither service takes a song without a name or an artist.
        if to.any() && !t.artist.is_empty() && !t.title.is_empty() {
            self.send(Work::Scrobble(to, Song::of(t), started));
        }
    }

    /// Signs in to Last.fm, answering with [`Job::LastFm`]: the session key, or why not.
    pub fn login(&self, api_key: &str, secret: &str, user: &str, password: &str) {
        self.send(Work::Login { api_key: api_key.trim().into(), secret: secret.trim().into(), user: user.trim().into(), password: password.into() });
    }
}

/// Last.fm's request signature: the parameters sorted by name and run together, then the
/// secret, through MD5.
fn signature(params: &BTreeMap<&str, String>, secret: &str) -> String {
    let mut h = Md5::new();
    for (k, v) in params {
        h.update(k.as_bytes());
        h.update(v.as_bytes());
    }
    h.update(secret.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn lastfm(method: &str, mut params: BTreeMap<&'static str, String>, api_key: &str, secret: &str) -> Result<Value, Refusal> {
    params.insert("method", method.to_string());
    params.insert("api_key", api_key.to_string());
    let sig = signature(&params, secret);
    params.insert("api_sig", sig);
    params.insert("format", "json".into());
    let mut resp = net::agent().post(LASTFM).send_form(params.iter().map(|(k, v)| (*k, v.as_str()))).map_err(|e| Refusal::Later(e.to_string()))?;
    let body: Value = resp.body_mut().read_json().map_err(|e| Refusal::Later(e.to_string()))?;
    if let Some(msg) = body.get("message").and_then(Value::as_str).filter(|_| body.get("error").is_some()) {
        return Err(match body["error"].as_u64() {
            // Invalid parameters or resource: this song will never do.
            Some(6 | 7) => Refusal::Never(msg.to_string()),
            _ => Refusal::Later(msg.to_string()),
        });
    }
    if !resp.status().is_success() {
        return Err(Refusal::Later(format!("Last.fm answered {}", resp.status())));
    }
    Ok(body)
}

fn lastfm_song(song: &Song) -> BTreeMap<&'static str, String> {
    let mut p = BTreeMap::new();
    p.insert("artist", song.artist.clone());
    p.insert("track", song.title.clone());
    if !song.album.is_empty() {
        p.insert("album", song.album.clone());
    }
    if !song.album_artist.is_empty() {
        p.insert("albumArtist", song.album_artist.clone());
    }
    if song.duration > 0.0 {
        p.insert("duration", (song.duration as u64).to_string());
    }
    if let Some(n) = song.track_no {
        p.insert("trackNumber", n.to_string());
    }
    p
}

fn listenbrainz(token: &str, kind: &str, song: &Song, at: Option<u64>) -> Result<(), Refusal> {
    let mut listen = json!({
        "track_metadata": {
            "artist_name": song.artist,
            "track_name": song.title,
            "additional_info": { "media_player": "Stereo", "submission_client": "Stereo", "submission_client_version": env!("CARGO_PKG_VERSION") },
        }
    });
    if !song.album.is_empty() {
        listen["track_metadata"]["release_name"] = json!(song.album);
    }
    if song.duration > 0.0 {
        listen["track_metadata"]["additional_info"]["duration_ms"] = json!((song.duration * 1000.0) as u64);
    }
    if let Some(at) = at {
        listen["listened_at"] = json!(at);
    }
    let resp = net::agent()
        .post(LISTENBRAINZ)
        .header("Authorization", format!("Token {token}"))
        .send_json(json!({ "listen_type": kind, "payload": [listen] }))
        .map_err(|e| Refusal::Later(e.to_string()))?;
    let why = format!("ListenBrainz answered {}", resp.status());
    match resp.status().as_u16() {
        200..=299 => Ok(()),
        400 => Err(Refusal::Never(why)),
        _ => Err(Refusal::Later(why)),
    }
}

impl Waiting {
    /// Notes how service `name` answered. Returns whether it's still to be sent there, and
    /// what went wrong.
    fn outcome(name: &str, r: Result<(), Refusal>) -> (bool, Option<String>) {
        match r {
            Ok(()) => (false, None),
            Err(Refusal::Never(e)) => (false, Some(format!("{name} refused one: {e}"))),
            Err(Refusal::Later(e)) => (true, Some(format!("{name}: {e}"))),
        }
    }

    /// Sends it to each service still to take it, among those set up. Returns what went wrong.
    fn send(&mut self, to: &To) -> Option<String> {
        let mut why = None;
        if let (true, Some((key, secret, sk))) = (self.lastfm, &to.lastfm) {
            let mut p = lastfm_song(&self.song);
            p.insert("timestamp", self.at.to_string());
            p.insert("sk", sk.clone());
            (self.lastfm, why) = Waiting::outcome("Last.fm", lastfm("track.scrobble", p, key, secret).map(drop));
        }
        if let (true, Some(token)) = (self.listenbrainz, &to.listenbrainz) {
            let (left, e) = Waiting::outcome("ListenBrainz", listenbrainz(token, "single", &self.song, Some(self.at)));
            self.listenbrainz = left;
            why = e.or(why);
        }
        why
    }
}

fn load(file: Option<&Path>) -> Vec<Waiting> {
    file.and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn keep(file: Option<&Path>, waiting: &[Waiting]) {
    let Some(file) = file else { return };
    let saved = if waiting.is_empty() {
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        serde_json::to_vec(waiting).map_err(std::io::Error::from).and_then(|b| crate::store::write(file, &b))
    };
    if let Err(e) = saved {
        eprintln!("stereo: couldn't keep the scrobbles waiting: {e}");
    }
}

/// Drops the oldest past the most kept.
fn trim(waiting: &mut Vec<Waiting>) {
    waiting.drain(..waiting.len().saturating_sub(MOST));
}

fn run(rx: Receiver<Work>, mut to: To, file: Option<PathBuf>, jobs: Sender<Job>, wake: rune::Waker) {
    let report = |j: Job| {
        let _ = jobs.send(j);
        wake();
    };
    // Scrobbles waiting to go out, or to go out again.
    let mut waiting = load(file.as_deref());
    loop {
        let work = match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(w) => Some(w),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match work {
            Some(Work::NowPlaying(now, song)) => {
                to = now;
                if let Some((key, secret, sk)) = &to.lastfm {
                    let mut p = lastfm_song(&song);
                    p.insert("sk", sk.clone());
                    let _ = lastfm("track.updateNowPlaying", p, key, secret);
                }
                if let Some(token) = &to.listenbrainz {
                    let _ = listenbrainz(token, "playing_now", &song, None);
                }
            }
            Some(Work::Scrobble(now, song, at)) => {
                to = now;
                waiting.push(Waiting { song, at, lastfm: to.lastfm.is_some(), listenbrainz: to.listenbrainz.is_some() });
                trim(&mut waiting);
                // Kept before it's sent, in case Stereo closes on the way.
                keep(file.as_deref(), &waiting);
            }
            Some(Work::Login { api_key, secret, user, password }) => {
                let mut p = BTreeMap::new();
                p.insert("username", user);
                p.insert("password", password);
                let answer = lastfm("auth.getMobileSession", p, &api_key, &secret)
                    .map_err(|e| match e {
                        Refusal::Later(e) | Refusal::Never(e) => e,
                    })
                    .and_then(|v| v["session"]["key"].as_str().map(str::to_string).ok_or_else(|| "Last.fm sent no session".to_string()));
                report(Job::LastFm(answer));
            }
            None => {}
        }
        if waiting.is_empty() || !to.any() {
            continue;
        }
        let before = waiting.clone();
        let mut last_error = None;
        for w in &mut waiting {
            let why = w.send(&to);
            let stuck = why.is_some() && (w.lastfm || w.listenbrainz);
            last_error = why.or(last_error);
            // One that has to wait means the rest would too.
            if stuck {
                break;
            }
        }
        waiting.retain(|w| w.lastfm || w.listenbrainz);
        if waiting != before {
            keep(file.as_deref(), &waiting);
        }
        if let Some(e) = last_error {
            report(Job::ScrobbleFailed(e));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_scrobbles_halfway_or_at_four_minutes() {
        assert!(!due(10.0, 25.0), "too short to count");
        assert!(!due(60.0, 200.0));
        assert!(due(100.0, 200.0));
        assert!(due(240.0, 900.0));
        assert!(!due(239.0, 900.0));
    }

    fn waiting(at: u64) -> Waiting {
        let song = Song { artist: "A".into(), title: "T".into(), album: String::new(), album_artist: String::new(), duration: 60.0, track_no: None };
        Waiting { song, at, lastfm: true, listenbrainz: false }
    }

    #[test]
    fn scrobbles_waiting_outlast_a_restart_and_the_oldest_go_first() {
        let file = std::env::temp_dir().join(format!("stereo-scrobbles-{}.json", std::process::id()));
        let some = vec![waiting(1), waiting(2)];
        keep(Some(&file), &some);
        assert_eq!(load(Some(&file)), some);
        keep(Some(&file), &[]);
        assert!(!file.exists());
        let mut many: Vec<Waiting> = (0..MOST as u64 + 3).map(waiting).collect();
        trim(&mut many);
        assert_eq!((many.len(), many[0].at), (MOST, 3));
    }

    #[test]
    fn a_refused_scrobble_is_dropped_and_a_delayed_one_waits() {
        assert!(!Waiting::outcome("x", Ok(())).0);
        assert!(!Waiting::outcome("x", Err(Refusal::Never("bad".into()))).0);
        assert!(Waiting::outcome("x", Err(Refusal::Later("offline".into()))).0);
    }

    #[test]
    fn signatures_follow_lastfms_recipe() {
        let mut p = BTreeMap::new();
        p.insert("method", "auth.getMobileSession".to_string());
        p.insert("api_key", "key".to_string());
        p.insert("username", "me".to_string());
        // md5("api_keykeymethodauth.getMobileSessionusernamemesecret")
        let mut h = Md5::new();
        h.update(b"api_keykeymethodauth.getMobileSessionusernamemesecret");
        let want: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(signature(&p, "secret"), want);
    }
}
