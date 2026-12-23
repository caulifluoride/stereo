//! Opus, which symphonia can take out of its container but has no decoder for. Symphonia reads
//! the Ogg (or Matroska) file, as it does for every other format, and opuscule decodes the
//! packets.

use std::path::Path;
use std::time::Duration;

use opuscule::{Decoder, MsDecoder};
use rodio::source::SeekError;
use rodio::{ChannelCount, Sample, SampleRate, Source};
use symphonia::core::codecs::CODEC_TYPE_OPUS;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::TimeBase;

/// Opus always decodes at 48 kHz, whatever rate the song was made at.
const RATE: u32 = 48_000;
/// The longest packet, in samples per channel: 120 ms.
const MAX_FRAME: usize = 5760;
/// How far ahead of a seek's target decoding starts, so the decoder has settled by the time the
/// song is heard: 80 ms, as RFC 7845 recommends.
const PREROLL: u64 = 3840;

/// For each channel in the WAV order the sound device expects, the surround channel (in Opus's
/// Vorbis order) that plays there; `None` where the two orders agree.
fn wav_order(channels: usize) -> Option<&'static [usize]> {
    match channels {
        3 => Some(&[0, 2, 1]),
        5 => Some(&[0, 2, 1, 3, 4]),
        6 => Some(&[0, 2, 1, 5, 3, 4]),
        7 => Some(&[0, 2, 1, 6, 5, 3, 4]),
        8 => Some(&[0, 2, 1, 7, 5, 6, 3, 4]),
        _ => None,
    }
}

/// An Opus song's samples, as rodio plays them.
pub struct Opus {
    format: Box<dyn FormatReader>,
    track: u32,
    layout: MsDecoder,
    /// One per stream in the file: an ordinary song has just the one.
    streams: Vec<Decoder>,
    channels: ChannelCount,
    /// The output gain from the file's header, as a factor.
    gain: f32,
    /// The container's timestamps: samples in Ogg, milliseconds in Matroska.
    time_base: TimeBase,
    /// The samples decoded ahead of the song's first, where the encoder was getting going.
    /// Timestamps count them; the song's own sample positions don't.
    pre_skip: u64,
    /// The song's length and how much of it is left to play, in samples per channel, if the
    /// file says.
    total: Option<u64>,
    left: Option<u64>,
    /// The packet decoded last, interleaved, and how many of its samples have been played.
    pcm: Vec<f32>,
    len: usize,
    at: usize,
    /// Samples per channel still to drop: the pre-skip at the start, or the preroll after a seek.
    skip: u64,
}

/// A timestamp in samples, and back.
fn samples(tb: TimeBase, ts: u64) -> u64 {
    (u128::from(ts) * u128::from(RATE) * u128::from(tb.numer) / u128::from(tb.denom)) as u64
}

fn timestamp(tb: TimeBase, samples: u64) -> u64 {
    (u128::from(samples) * u128::from(tb.denom) / (u128::from(RATE) * u128::from(tb.numer))) as u64
}

impl Opus {
    /// Opens the file if its audio is Opus; `None` if it's something else.
    pub fn open(path: &Path) -> Result<Option<Opus>, String> {
        let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let mss = MediaSourceStream::new(Box::new(f), Default::default());
        let options = FormatOptions { enable_gapless: true, ..Default::default() };
        let Ok(probed) = symphonia::default::get_probe().format(&hint, mss, &options, &MetadataOptions::default()) else { return Ok(None) };
        let format = probed.format;
        let Some(track) = format.tracks().iter().find(|t| t.codec_params.codec == CODEC_TYPE_OPUS) else { return Ok(None) };
        let params = &track.codec_params;
        let head = params.extra_data.as_deref().ok_or("the Opus header is missing")?;
        let Head { layout, channels, pre_skip, gain } = parse_head(head)?;
        let streams = (0..layout.nb_streams()).map(|s| Decoder::new(opuscule::SampleRate::Hz48000, layout.stream_channels(s))).collect();
        let time_base = params.time_base.unwrap_or(TimeBase::new(1, RATE));
        let total = params.n_frames.map(|n| samples(time_base, n).saturating_sub(pre_skip));
        Ok(Some(Opus {
            track: track.id,
            format,
            layout,
            streams,
            channels: ChannelCount::new(channels as u16).expect("the header has at least one channel"),
            gain,
            time_base,
            pre_skip,
            total,
            left: total,
            pcm: vec![0.0; MAX_FRAME * channels],
            len: 0,
            at: 0,
            skip: pre_skip,
        }))
    }

    /// Decodes the next packet into `pcm`; false at the end of the song.
    fn refill(&mut self) -> bool {
        let ch = usize::from(self.channels.get());
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(_) => return false,
            };
            if packet.track_id() != self.track {
                continue;
            }
            // A damaged packet is skipped, as symphonia skips them for other formats.
            let Ok(n) = self.layout.decode(&mut self.streams, Some(&packet.data), &mut self.pcm, false) else { continue };
            // Symphonia's trims don't know about Opus's pre-skip, so the song's ends are worked out here.
            let drop = self.skip.min(n as u64);
            self.skip -= drop;
            let mut take = n as u64 - drop;
            if let Some(left) = &mut self.left {
                take = take.min(*left);
                *left -= take;
                if take == 0 && *left == 0 {
                    return false;
                }
            }
            if take == 0 {
                continue;
            }
            self.at = drop as usize * ch;
            self.len = (drop + take) as usize * ch;
            return true;
        }
    }
}

/// What an `OpusHead` packet says (RFC 7845 §5.1).
struct Head {
    layout: MsDecoder,
    channels: usize,
    pre_skip: u64,
    /// As a factor.
    gain: f32,
}

fn parse_head(head: &[u8]) -> Result<Head, String> {
    if head.len() < 19 || &head[..8] != b"OpusHead" {
        return Err("the Opus header is damaged".into());
    }
    let channels = usize::from(head[9]);
    let pre_skip = u64::from(u16::from_le_bytes([head[10], head[11]]));
    // Q7.8 decibels.
    let db = f32::from(i16::from_le_bytes([head[16], head[17]])) / 256.0;
    if channels == 0 {
        return Err("the Opus header is damaged".into());
    }
    let (streams, coupled, mapping) = match head[18] {
        // Family 0 is mono or stereo only.
        0 if channels > 2 => return Err("the Opus header is damaged".into()),
        0 => (1, channels - 1, &[0u8, 1][..channels]),
        _ if head.len() >= 21 + channels => (usize::from(head[19]), usize::from(head[20]), &head[21..21 + channels]),
        _ => return Err("the Opus header is damaged".into()),
    };
    let mapping: Vec<u8> = match wav_order(channels) {
        Some(order) => order.iter().map(|&i| mapping[i]).collect(),
        None => mapping.to_vec(),
    };
    let layout = MsDecoder::new(channels, streams, coupled, &mapping).map_err(|e| format!("the Opus header is damaged ({e})"))?;
    Ok(Head { layout, channels, pre_skip, gain: 10f32.powf(db / 20.0) })
}

impl Iterator for Opus {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.at >= self.len && !self.refill() {
            return None;
        }
        let x = self.pcm[self.at];
        self.at += 1;
        Some(x * self.gain)
    }
}

impl Source for Opus {
    fn current_span_len(&self) -> Option<usize> {
        Some(self.len - self.at)
    }
    fn channels(&self) -> ChannelCount {
        self.channels
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE).expect("48 kHz isn't zero")
    }
    fn total_duration(&self) -> Option<Duration> {
        self.total.map(|t| Duration::from_secs_f64(t as f64 / f64::from(RATE)))
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let mut target = (pos.as_secs_f64() * f64::from(RATE)) as u64;
        if let Some(total) = self.total {
            target = target.min(total);
        }
        // Where the target is among the decoded samples, which start with the pre-skip.
        let decoded = target + self.pre_skip;
        let to = SeekTo::TimeStamp { ts: timestamp(self.time_base, decoded.saturating_sub(PREROLL)), track_id: self.track };
        let seeked = self.format.seek(SeekMode::Accurate, to).map_err(|e| SeekError::Other(std::sync::Arc::new(e)))?;
        // Decoding restarts from silence; the preroll is there to cover the join.
        for (s, d) in self.streams.iter_mut().enumerate() {
            *d = Decoder::new(opuscule::SampleRate::Hz48000, self.layout.stream_channels(s));
        }
        self.skip = decoded.saturating_sub(samples(self.time_base, seeked.actual_ts));
        self.left = self.total.map(|t| t - target);
        self.at = 0;
        self.len = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(channels: u8, gain: i16, family: u8, rest: &[u8]) -> Vec<u8> {
        let mut h = b"OpusHead".to_vec();
        h.extend([1, channels, 0x38, 0x01, 0x80, 0xbb, 0, 0]);
        h.extend(gain.to_le_bytes());
        h.push(family);
        h.extend(rest);
        h
    }

    #[test]
    fn the_header_gives_the_layout_and_gain() {
        let h = parse_head(&head(2, 0, 0, &[])).unwrap();
        assert_eq!((h.layout.nb_streams(), h.channels, h.pre_skip, h.gain), (1, 2, 312, 1.0));
        // +6 dB in Q7.8.
        let h = parse_head(&head(1, 6 * 256, 0, &[])).unwrap();
        assert!((h.gain - 1.995).abs() < 0.01);
        // 5.1: four streams, two of them coupled.
        let h = parse_head(&head(6, 0, 1, &[4, 2, 0, 4, 1, 2, 3, 5])).unwrap();
        assert_eq!(h.layout.nb_streams(), 4);
        assert!(parse_head(&head(3, 0, 0, &[])).is_err(), "family 0 has two channels at most");
        assert!(parse_head(&head(0, 0, 0, &[])).is_err());
        assert!(parse_head(b"OpusTags").is_err());
        assert!(parse_head(&head(6, 0, 1, &[4, 2, 0])).is_err());
    }
}
