//! What the audio thread does to each song's samples on their way out: volume levelling from
//! its ReplayGain tags, the ten-band equaliser, and the effects (mono, crossfeed for headphones,
//! vocal removal and compression). They read [`Tone`], which the UI changes
//! while a song plays; the next samples pick a change up.

use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use lofty::prelude::*;
use rodio::source::SeekError;
use rodio::{ChannelCount, Sample, SampleRate, Source};

use crate::settings::{EQ_BANDS, Effects, Gain};

/// The levelling and equaliser settings, as the UI last set them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ToneSettings {
    pub gain: Gain,
    /// Decibels added to the ReplayGain level.
    pub preamp: f32,
    /// Decibels for songs with no ReplayGain tags.
    pub fallback: f32,
    pub effects: Effects,
    pub eq_on: bool,
    pub eq: [f32; 10],
}

#[derive(Default)]
pub struct Tone {
    version: AtomicU64,
    settings: Mutex<ToneSettings>,
}

impl Tone {
    pub fn set(&self, t: ToneSettings) {
        *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = t;
        self.version.fetch_add(1, Ordering::Release);
    }

    fn get(&self) -> ToneSettings {
        *self.settings.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A song's ReplayGain tags: gains in decibels, peaks as sample amplitudes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    pub track_gain: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_gain: Option<f32>,
    pub album_peak: Option<f32>,
}

/// "-6.54 dB" or "0.98765" to a number.
fn number(s: &str) -> Option<f32> {
    s.trim().trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace()).trim().parse().ok()
}

pub fn read_levels(path: &Path) -> Levels {
    let Ok(tagged) = lofty::read_from_path(path) else { return Levels::default() };
    let mut l = Levels::default();
    for tag in tagged.tags() {
        let get = |k: ItemKey| tag.get_string(k).and_then(number);
        l.track_gain = l.track_gain.or(get(ItemKey::ReplayGainTrackGain));
        l.track_peak = l.track_peak.or(get(ItemKey::ReplayGainTrackPeak));
        l.album_gain = l.album_gain.or(get(ItemKey::ReplayGainAlbumGain));
        l.album_peak = l.album_peak.or(get(ItemKey::ReplayGainAlbumPeak));
        // Opus's own: 256ths of a decibel to -23 LUFS, where ReplayGain aims for -18.
        let r128 = |k: ItemKey| get(k).map(|v| v / 256.0 + 5.0);
        l.track_gain = l.track_gain.or(r128(ItemKey::R128TrackGain));
        l.album_gain = l.album_gain.or(r128(ItemKey::R128AlbumGain));
    }
    l
}

impl Levels {
    /// The gain to play at, as a factor: the tag's (album, falling back to track) plus the
    /// preamp, held down so the song's peak doesn't clip. Without a tag it's `fallback`.
    pub fn factor(&self, mode: Gain, preamp: f32, fallback: f32) -> f32 {
        let (gain, peak) = match mode {
            Gain::Off => return 1.0,
            Gain::Track => (self.track_gain.or(self.album_gain), self.track_peak.or(self.album_peak)),
            // The UI says which, song by song; by album if it hasn't.
            Gain::Album | Gain::Auto => (self.album_gain.or(self.track_gain), self.album_peak.or(self.track_peak)),
        };
        let Some(db) = gain else { return 10f32.powf(fallback / 20.0) };
        let f = 10f32.powf((db + preamp) / 20.0);
        match peak {
            Some(p) if p > 0.0 => f.min(1.0 / p),
            _ => f,
        }
    }
}

/// One peaking filter (the Audio EQ Cookbook's), transposed direct form II, per channel.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

/// An octave band's width.
const Q: f32 = 1.41;

impl Biquad {
    fn peaking(freq: f32, gain_db: f32, rate: f32) -> Biquad {
        let a = 10f32.powf(gain_db / 40.0);
        let w = std::f32::consts::TAU * freq / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * Q);
        let a0 = 1.0 + alpha / a;
        Biquad {
            b0: (1.0 + alpha * a) / a0,
            b1: -2.0 * cos / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha / a) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// A one-pole low-pass filter.
#[derive(Clone, Copy, Default)]
struct LowPass {
    k: f32,
    y: f32,
}

impl LowPass {
    fn new(freq: f32, rate: f32) -> LowPass {
        LowPass { k: 1.0 - (-std::f32::consts::TAU * freq / rate).exp(), y: 0.0 }
    }

    fn run(&mut self, x: f32) -> f32 {
        self.y += self.k * (x - self.y);
        self.y
    }
}

/// The effects' memory from one frame to the next.
#[derive(Clone, Copy, Default)]
struct Rack {
    on: Effects,
    /// What each ear hears of the other side: the head keeps the high notes out.
    cross: [LowPass; 2],
    /// The bass in the middle, which stays when the voice goes.
    bass: LowPass,
    /// How loud it's been, and how fast that rises and falls.
    level: f32,
    attack: f32,
    release: f32,
}

impl Rack {
    fn new(on: Effects, rate: f32) -> Rack {
        let time = |secs: f32| 1.0 - (-1.0 / (secs * rate)).exp();
        Rack { on, cross: [LowPass::new(700.0, rate); 2], bass: LowPass::new(180.0, rate), level: 0.0, attack: time(0.005), release: time(0.25) }
    }

    fn run(&mut self, frame: &mut [f32]) {
        if let [l, r] = frame {
            if self.on.karaoke {
                let mid = (*l + *r) / 2.0;
                let voice = mid - self.bass.run(mid);
                *l -= voice;
                *r -= voice;
            }
            if self.on.crossfeed {
                const LEVEL: f32 = 0.5;
                let (from_l, from_r) = (self.cross[0].run(*l), self.cross[1].run(*r));
                *l = (*l + LEVEL * from_r) / (1.0 + LEVEL);
                *r = (*r + LEVEL * from_l) / (1.0 + LEVEL);
            }
        }
        if self.on.mono {
            let mean = frame.iter().sum::<f32>() / frame.len().max(1) as f32;
            frame.fill(mean);
        }
        if self.on.compress {
            // Three to one above -24 dB, then up by 8 dB.
            const FROM: f32 = 0.063;
            const RATIO: f32 = 3.0;
            const UP: f32 = 2.5;
            let peak = frame.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            self.level += (peak - self.level) * if peak > self.level { self.attack } else { self.release };
            let gain = if self.level > FROM { (self.level / FROM).powf(1.0 / RATIO - 1.0) } else { 1.0 };
            for x in frame {
                *x *= gain * UP;
            }
        }
    }
}

/// A song's samples, levelled, equalised and put through the effects, a frame (one sample for
/// each channel) at a time.
pub struct Dsp<S> {
    inner: S,
    tone: Arc<Tone>,
    levels: Levels,
    seen: u64,
    rate: SampleRate,
    channels: ChannelCount,
    gain: f32,
    /// One filter chain per channel; empty with the equaliser off or flat.
    filters: Vec<Vec<Biquad>>,
    rack: Rack,
    /// The frame going out, and how much of it has gone.
    frame: Vec<Sample>,
    at: usize,
    /// Frames until the settings are looked at again.
    check: u32,
}

impl<S: Source> Dsp<S> {
    pub fn new(inner: S, tone: Arc<Tone>, levels: Levels) -> Dsp<S> {
        let (rate, channels) = (inner.sample_rate(), inner.channels());
        let mut d = Dsp { inner, tone, levels, seen: 0, rate, channels, gain: 1.0, filters: Vec::new(), rack: Rack::default(), frame: Vec::new(), at: 0, check: 0 };
        d.update();
        d
    }

    fn update(&mut self) {
        self.seen = self.tone.version.load(Ordering::Acquire);
        let t = self.tone.get();
        self.rate = self.inner.sample_rate();
        self.channels = self.inner.channels();
        let rate = self.rate.get() as f32;
        let mut gain = self.levels.factor(t.gain, t.preamp, t.fallback);
        let old = std::mem::take(&mut self.filters);
        if t.eq_on && t.eq.iter().any(|&g| g != 0.0) {
            let nyquist = rate / 2.0;
            let chain: Vec<Biquad> = EQ_BANDS.iter().zip(t.eq).filter(|&(&f, _)| f < nyquist * 0.9).map(|(&f, g)| Biquad::peaking(f, g, rate)).collect();
            // Boosts would clip at full scale; bring the whole song down by the biggest one.
            let boost = t.eq.iter().copied().fold(0.0f32, f32::max);
            gain *= 10f32.powf(-boost / 20.0);
            self.filters = vec![chain; usize::from(self.channels.get())];
            // Moving a slider carries on from where the filters were; starting them over clicks.
            for (new, old) in self.filters.iter_mut().flatten().zip(old.iter().flatten()) {
                (new.z1, new.z2) = (old.z1, old.z2);
            }
        }
        if self.rack.on != t.effects || self.rack.attack == 0.0 {
            self.rack = Rack::new(t.effects, rate);
        }
        self.gain = gain;
    }

    /// Reads and works on the next frame; false at the end.
    fn refill(&mut self) -> bool {
        // The rate and channels can only change where one span of samples ends.
        if self.inner.sample_rate() != self.rate || self.inner.channels() != self.channels {
            self.rack.attack = 0.0;
            self.update();
        }
        if self.check == 0 {
            self.check = 2048;
            if self.tone.version.load(Ordering::Acquire) != self.seen {
                self.update();
            }
        }
        self.check -= 1;
        self.at = 0;
        self.frame.clear();
        self.frame.extend(self.inner.by_ref().take(usize::from(self.channels.get())));
        for (x, chain) in self.frame.iter_mut().zip(&mut self.filters) {
            *x = chain.iter_mut().fold(*x, |x, f| f.run(x));
        }
        self.rack.run(&mut self.frame);
        for x in &mut self.frame {
            *x = (*x * self.gain).clamp(-1.0, 1.0);
        }
        !self.frame.is_empty()
    }
}

impl<S: Source> Iterator for Dsp<S> {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.at >= self.frame.len() && !self.refill() {
            return None;
        }
        self.at += 1;
        Some(self.frame[self.at - 1])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let held = self.frame.len() - self.at;
        let (low, high) = self.inner.size_hint();
        (low + held, high.map(|h| h + held))
    }
}

impl<S: Source> Source for Dsp<S> {
    fn current_span_len(&self) -> Option<usize> {
        let held = self.frame.len() - self.at;
        // What's held is the old span's; the new one may have another rate or channels.
        if held > 0 && (self.inner.sample_rate() != self.rate || self.inner.channels() != self.channels) {
            return Some(held);
        }
        self.inner.current_span_len().map(|n| n + held)
    }
    fn channels(&self) -> ChannelCount {
        if self.at < self.frame.len() { self.channels } else { self.inner.channels() }
    }
    fn sample_rate(&self) -> SampleRate {
        if self.at < self.frame.len() { self.rate } else { self.inner.sample_rate() }
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        // Ringing from before the seek would click; the filters start again from silence.
        for f in self.filters.iter_mut().flatten() {
            (f.z1, f.z2) = (0.0, 0.0);
        }
        self.rack = Rack::new(self.rack.on, self.rate.get() as f32);
        self.frame.clear();
        self.at = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaygain_levels_follow_the_mode_and_hold_the_peak_down() {
        let l = Levels { track_gain: Some(-6.0), track_peak: Some(0.5), album_gain: Some(-3.0), album_peak: None };
        assert_eq!(l.factor(Gain::Off, 0.0, 3.0), 1.0);
        assert!((l.factor(Gain::Track, 0.0, 0.0) - 0.501).abs() < 0.01);
        assert!((l.factor(Gain::Album, 0.0, 0.0) - 0.708).abs() < 0.01);
        // +12 dB would push a 0.5 peak past full scale: held at 2x.
        assert!((l.factor(Gain::Track, 12.0, 0.0) - 2.0).abs() < 0.01);
        assert_eq!(Levels::default().factor(Gain::Track, 6.0, 0.0), 1.0);
        assert!((Levels::default().factor(Gain::Track, 6.0, -6.0) - 0.501).abs() < 0.01);
        assert_eq!(number("-6.54 dB"), Some(-6.54));
        assert_eq!(number("0.98"), Some(0.98));
    }

    fn play(samples: Vec<f32>, t: ToneSettings) -> Vec<f32> {
        let tone = Arc::new(Tone::default());
        tone.set(t);
        let s = rodio::buffer::SamplesBuffer::new(ChannelCount::new(2).unwrap(), SampleRate::new(44_100).unwrap(), samples);
        Dsp::new(s, tone, Levels::default()).collect()
    }

    /// A second of stereo: a 1 kHz tone, `l` and `r` loud.
    fn stereo(l: f32, r: f32) -> Vec<f32> {
        (0..44_100).flat_map(|i| {
            let x = (i as f32 * 1000.0 * std::f32::consts::TAU / 44_100.0).sin();
            [x * l, x * r]
        }).collect()
    }

    fn loud(s: &[f32], channel: usize) -> f32 {
        s.iter().skip(20_000 + channel).step_by(2).fold(0.0, |m, x| m.max(x.abs()))
    }

    #[test]
    fn with_nothing_on_the_samples_pass_through() {
        let s = stereo(0.5, 0.2);
        assert_eq!(play(s.clone(), ToneSettings::default()), s);
    }

    #[test]
    fn effects_do_what_they_say() {
        let with = |f: fn(&mut Effects), l, r| {
            let mut e = Effects::default();
            f(&mut e);
            let out = play(stereo(l, r), ToneSettings { effects: e, ..ToneSettings::default() });
            (loud(&out, 0), loud(&out, 1))
        };
        let (l, r) = with(|e| e.mono = true, 0.8, 0.0);
        assert!((l - 0.4).abs() < 0.01 && (r - 0.4).abs() < 0.01, "{l} {r}");
        let (l, r) = with(|e| e.crossfeed = true, 0.8, 0.0);
        assert!(l > 0.5 && r > 0.05 && r < 0.25, "{l} {r}");
        let (l, r) = with(|e| e.karaoke = true, 0.8, 0.8);
        assert!(l < 0.2 && r < 0.2, "the middle goes: {l} {r}");
        let (l, r) = with(|e| e.karaoke = true, 0.8, -0.8);
        assert!(l > 0.75 && r > 0.75, "the sides stay: {l} {r}");
        let (quiet, _) = with(|e| e.compress = true, 0.05, 0.05);
        let (high, _) = with(|e| e.compress = true, 0.9, 0.9);
        assert!(quiet > 0.1 && high < 0.7 && high > quiet, "{quiet} {high}");
    }

    #[test]
    fn a_flat_band_passes_a_tone_through_and_a_boost_raises_it() {
        let rate = 44_100.0;
        let tone = |f: &mut Biquad| -> f32 {
            (0..44_100).map(|i| f.run((i as f32 * 1000.0 * std::f32::consts::TAU / rate).sin())).skip(4410).fold(0.0f32, |m, x| m.max(x.abs()))
        };
        assert!((tone(&mut Biquad::peaking(1000.0, 0.0, rate)) - 1.0).abs() < 0.01);
        let boosted = tone(&mut Biquad::peaking(1000.0, 6.0, rate));
        assert!((boosted - 2.0).abs() < 0.05, "{boosted}");
        // A band far away leaves it nearly alone.
        assert!((tone(&mut Biquad::peaking(32.0, 6.0, rate)) - 1.0).abs() < 0.05);
    }
}
