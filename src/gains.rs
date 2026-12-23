//! Measuring how loud songs are, for Sound Check: each song's loudness by EBU R 128, and its
//! album's taken together, written into the files as ReplayGain tags for any player to use.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ebur128::{EbuR128, Mode};
use lofty::config::WriteOptions;
use lofty::prelude::*;
use lofty::tag::Tag;
use rodio::Source;

use crate::library::why;

/// What ReplayGain 2 levels songs to, in LUFS.
const TARGET: f64 = -18.0;

/// A gain in decibels, and the loudest sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub gain: f64,
    pub peak: f64,
}

fn level(loudness: f64, peak: f64) -> Option<Level> {
    // Silence has no loudness to level.
    loudness.is_finite().then_some(Level { gain: TARGET - loudness, peak })
}

fn peak(e: &EbuR128) -> f64 {
    (0..e.channels()).filter_map(|c| e.sample_peak(c).ok()).fold(0.0, f64::max)
}

fn measure(source: impl Source, stop: &AtomicBool) -> Result<EbuR128, String> {
    let channels = usize::from(source.channels().get());
    let mut e = EbuR128::new(channels as u32, source.sample_rate().get(), Mode::I | Mode::SAMPLE_PEAK | Mode::HISTOGRAM).map_err(|e| e.to_string())?;
    let mut block = Vec::with_capacity(channels * 4096);
    let mut source = source.into_iter();
    loop {
        block.clear();
        block.extend(source.by_ref().take(channels * 4096));
        let whole = block.len() / channels * channels;
        if whole == 0 || stop.load(Ordering::Relaxed) {
            return Ok(e);
        }
        e.add_frames_f32(&block[..whole]).map_err(|e| e.to_string())?;
    }
}

fn write(path: &Path, song: Level, album: Option<Level>) -> Result<(), String> {
    let mut tagged = lofty::read_from_path(path).map_err(|e| why(&e))?;
    if tagged.primary_tag().is_none() {
        tagged.insert_tag(Tag::new(tagged.primary_tag_type()));
    }
    let tag = tagged.primary_tag_mut().ok_or("the file has no tag")?;
    let mut put = |gain: ItemKey, peak: ItemKey, l: Level| {
        tag.insert_text(gain, format!("{:+.2} dB", l.gain)) && tag.insert_text(peak, format!("{:.6}", l.peak))
    };
    if !put(ItemKey::ReplayGainTrackGain, ItemKey::ReplayGainTrackPeak, song) {
        return Err("this kind of file can't hold ReplayGain tags".into());
    }
    if let Some(a) = album {
        put(ItemKey::ReplayGainAlbumGain, ItemKey::ReplayGainAlbumPeak, a);
    }
    tagged.save_to_path(path, WriteOptions::default()).map_err(|e| why(&e))
}

/// Measures and tags each album's songs (one without an album being a group of its own),
/// counting them off in `done`, until `stop`. Returns the files it couldn't do, and why.
pub fn run(albums: Vec<(bool, Vec<PathBuf>)>, done: &AtomicUsize, stop: &AtomicBool) -> Vec<String> {
    let mut failed = Vec::new();
    for (is_album, files) in albums {
        let mut songs = Vec::new();
        for f in files {
            match crate::audio::decode(&f).and_then(|s| measure(s, stop)) {
                Ok(e) => songs.push((f, e)),
                Err(e) => failed.push(format!("{}: {e}", f.display())),
            }
            if stop.load(Ordering::Relaxed) {
                return failed;
            }
            done.fetch_add(1, Ordering::Relaxed);
        }
        let album = is_album
            .then(|| EbuR128::loudness_global_multiple(songs.iter().map(|(_, e)| e)).ok())
            .flatten()
            .and_then(|l| level(l, songs.iter().map(|(_, e)| peak(e)).fold(0.0, f64::max)));
        for (f, e) in &songs {
            let result = match e.loudness_global().ok().and_then(|l| level(l, peak(e))) {
                Some(song) => write(f, song, album),
                None => Err("it's silent, or too short to measure".into()),
            };
            if let Err(e) = result {
                failed.push(format!("{}: {e}", f.display()));
            }
        }
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_measured_song_is_tagged_with_its_gain() {
        let dir = std::env::temp_dir().join(format!("stereo-gain-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tone.wav");
        crate::audio::tests::tone(&file);
        let done = AtomicUsize::new(0);
        let failed = run(vec![(true, vec![file.clone()])], &done, &AtomicBool::new(false));
        assert_eq!(failed, Vec::<String>::new());
        assert_eq!(done.load(Ordering::Relaxed), 1);
        let l = crate::dsp::read_levels(&file);
        // The tone's peak is 8000 of 32768, -12.25 dB; a sine is 3 dB less loud than its peak,
        // and at 440 Hz the standard takes off 0.7 more: -15.95 LUFS, 2.05 above the target.
        assert!((l.track_gain.unwrap() - -2.05).abs() < 0.1, "{l:?}");
        assert!((l.track_peak.unwrap() - 0.244).abs() < 0.01, "{l:?}");
        assert_eq!(l.album_gain, l.track_gain);
        let _ = std::fs::remove_dir_all(dir);
    }
}
