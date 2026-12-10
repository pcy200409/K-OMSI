//! Music from files, for a bus radio's MEDIA / USB source: the audio files of a folder
//! (the vehicle's `Music`), played one after the other on a thread of their own into a
//! `StreamBuf` the mixer plays, like a station. The playing file's name is the title
//! (`GetRadioSong`), the source's name the station's (`GetRadioName`); `skip` moves to the
//! next or an earlier file at once (what was buffered of the old one is dropped).

use crate::stream::StreamBuf;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Seconds decoded ahead at most: little, so that a skip is heard at once.
const AHEAD: f32 = 2.0;

const EXTENSIONS: [&str; 8] = ["mp3", "flac", "ogg", "oga", "m4a", "aac", "wav", "mp4"];

/// The audio files under `dir` (its subfolders too), in name order.
pub fn music_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, out: &mut Vec<PathBuf>, depth: u32) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut items: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        items.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        for p in items {
            if p.is_dir() {
                if depth < 4 {
                    walk(&p, out, depth + 1);
                }
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
            {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out, 0);
    out
}

/// A playing list of files.
pub struct Media {
    pub buf: Arc<StreamBuf>,
    skip: Arc<AtomicI64>,
}

impl Media {
    /// Play `files` from the first, in a loop; `name` = the source's name for the display.
    pub fn open(files: Vec<PathBuf>, name: &str) -> Media {
        let buf = Arc::new(StreamBuf::default());
        let skip = Arc::new(AtomicI64::new(0));
        let (b, s, name) = (buf.clone(), skip.clone(), name.to_string());
        let spawned = std::thread::Builder::new()
            .name("media".into())
            .spawn(move || run(&b, &s, &files, &name));
        if let Err(e) = spawned {
            log::warn!("media: cannot start: {e}");
            buf.set_status("cannot start");
        }
        Media { buf, skip }
    }

    /// `n` files on (negative: back).
    pub fn skip(&self, n: i64) {
        self.skip.fetch_add(n, Ordering::AcqRel);
    }
}

fn run(buf: &StreamBuf, skip: &AtomicI64, files: &[PathBuf], name: &str) {
    if files.is_empty() {
        buf.set_meta(name, "");
        buf.set_status("no files");
        return;
    }
    let n = files.len() as i64;
    let mut idx: i64 = 0;
    let mut failed_in_row = 0;
    while !buf.is_closed() {
        let f = &files[idx as usize];
        let title = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        buf.set_meta(name, &title);
        buf.set_status(title.clone());
        match play_file(buf, skip, f) {
            Ok(Some(d)) => {
                // skipped: drop what is buffered of this one
                buf.flush();
                idx = (idx + d).rem_euclid(n);
                failed_in_row = 0;
            }
            Ok(None) => {
                idx = (idx + 1).rem_euclid(n);
                failed_in_row = 0;
            }
            Err(e) => {
                log::warn!("media {}: {e}", f.display());
                idx = (idx + 1).rem_euclid(n);
                failed_in_row += 1;
                if failed_in_row >= files.len() {
                    // nothing plays: do not spin, wait for a skip or the end
                    buf.set_status("cannot play the files");
                    while !buf.is_closed() && skip.load(Ordering::Acquire) == 0 {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    failed_in_row = 0;
                }
            }
        }
    }
}

/// Decode one file into the buffer: `Some(n)` when a skip of n came, `None` at its end.
fn play_file(buf: &StreamBuf, skip: &AtomicI64, path: &Path) -> anyhow::Result<Option<i64>> {
    let file = std::fs::File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(e);
    }
    let mut format = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())?
        .format;
    let track = format
        .default_track()
        .ok_or_else(|| anyhow::anyhow!("no audio"))?
        .clone();
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
    let mut samples: Option<SampleBuffer<f32>> = None;
    loop {
        let d = skip.swap(0, Ordering::AcqRel);
        if d != 0 {
            return Ok(Some(d));
        }
        if buf.is_closed() {
            return Ok(None);
        }
        if buf.buffered() > AHEAD {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track.id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count().max(1);
        let sb = match &mut samples {
            Some(s) if s.capacity() >= decoded.capacity() * ch => s,
            _ => samples.insert(SampleBuffer::new(decoded.capacity() as u64, spec)),
        };
        sb.copy_interleaved_ref(decoded);
        let data = sb.samples();
        buf.push(spec.rate, data.chunks_exact(ch).map(|f| if ch >= 2 { [f[0], f[1]] } else { [f[0], f[0]] }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_files_are_the_audio_files_in_name_order_subfolders_too() {
        let d = std::env::temp_dir().join(format!("omsi_media_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("b_album")).unwrap();
        for f in ["b.MP3", "a.flac", "cover.jpg", "notes.txt", "b_album/1.ogg"] {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        let names: Vec<String> = music_files(&d)
            .iter()
            .map(|p| p.strip_prefix(&d).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(names, vec!["a.flac", "b.MP3", "b_album/1.ogg"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A WAV of our own played, then skipped: the title follows, the sound arrives.
    #[test]
    fn files_play_and_a_skip_moves_on() {
        let d = std::env::temp_dir().join(format!("omsi_media_play_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for (name, secs) in [("one", 5u32), ("two", 5u32)] {
            let rate = 8000u32;
            let n = rate * secs;
            let mut w = Vec::new();
            w.extend_from_slice(b"RIFF");
            w.extend_from_slice(&(36 + n * 2).to_le_bytes());
            w.extend_from_slice(b"WAVEfmt ");
            w.extend_from_slice(&16u32.to_le_bytes());
            w.extend_from_slice(&1u16.to_le_bytes());
            w.extend_from_slice(&1u16.to_le_bytes());
            w.extend_from_slice(&rate.to_le_bytes());
            w.extend_from_slice(&(rate * 2).to_le_bytes());
            w.extend_from_slice(&2u16.to_le_bytes());
            w.extend_from_slice(&16u16.to_le_bytes());
            w.extend_from_slice(b"data");
            w.extend_from_slice(&(n * 2).to_le_bytes());
            for i in 0..n {
                let s = ((i as f32 * 0.05).sin() * 8000.0) as i16;
                w.extend_from_slice(&s.to_le_bytes());
            }
            std::fs::write(d.join(format!("{name}.wav")), w).unwrap();
        }
        let m = Media::open(music_files(&d), "USB");
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(m.buf.station_name(), "USB");
        assert_eq!(m.buf.title(), "one");
        assert!(m.buf.buffered() > 0.5, "{}", m.buf.buffered());
        m.skip(1);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(m.buf.title(), "two");
        m.skip(-1);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(m.buf.title(), "one");
        m.buf.close();
        let _ = std::fs::remove_dir_all(&d);
    }
}
