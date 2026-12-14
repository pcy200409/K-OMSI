//! Internet radio: a station's stream read over HTTP(S) and decoded (MP3, AAC in ADTS, Ogg
//! Vorbis) on a thread of its own into a `StreamBuf` the mixer plays. Nothing is downloaded
//! ahead: it is live, like a car radio. Playlist addresses (.m3u, .pls) are followed, live
//! HLS playlists (.m3u8: AAC pieces, also in MPEG-TS) are played piece by piece (`hls`), the
//! song titles a Shoutcast/Icecast server sends in between (ICY metadata) are taken out of
//! the sound and kept as the status, and a connection that drops is made again.

use crate::stream::StreamBuf;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Seconds of sound read ahead at most; a server that sends a burst at the start (many do,
/// to fill a player's buffer) is simply read more slowly.
const AHEAD: f32 = 8.0;

/// Start playing `url` into a new buffer; `close()` on it ends the reader.
pub fn open(url: &str) -> Arc<StreamBuf> {
    let buf = Arc::new(StreamBuf::default());
    let (b, url) = (buf.clone(), url.to_string());
    let spawned = std::thread::Builder::new()
        .name("radio".into())
        .spawn(move || run(&b, &url));
    if let Err(e) = spawned {
        log::warn!("radio: cannot start the radio: {e}");
        buf.set_status("cannot start the radio");
    }
    buf
}

fn run(buf: &StreamBuf, url: &str) {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(15))
        .user_agent(&format!(
            "openOMSI/{}",
            option_env!("OPENOMSI_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
        ))
        .build();
    let mut wait = 2u64;
    while !buf.is_closed() {
        buf.set_status("connecting …");
        match play(&agent, buf, url) {
            Ok(()) => wait = 2,
            Err(e) => {
                if buf.is_closed() {
                    return;
                }
                log::warn!("radio {url}: {e}");
                buf.set_status("no signal");
            }
        }
        // the connection ended or failed: try again, less often the longer it fails
        for _ in 0..wait * 10 {
            if buf.is_closed() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        wait = (wait * 2).min(30);
    }
}

/// Where the sound is: a stream read as it comes, or a live HLS playlist (by pieces).
enum Source {
    Direct(Box<ureq::Response>),
    /// the address of the HLS media playlist
    Hls(String),
}

/// Where the sound is: `url` itself, the first address of the playlist it names, or the HLS
/// stream an `.m3u8` is. A broadcaster's address that answers with JSON (a live page's API,
/// as KBS has) is searched for the `.m3u8` it names.
fn resolve(agent: &ureq::Agent, url: &str) -> anyhow::Result<Source> {
    let mut url = url.to_string();
    for _ in 0..6 {
        let resp = crate::hls::get(agent, &url, true)?;
        let ctype = resp.content_type().to_ascii_lowercase();
        let lower = url.to_ascii_lowercase();
        let path = lower.split(['?', '#']).next().unwrap_or("");
        let json = ctype.contains("json");
        let playlist = json
            || ctype.contains("mpegurl")
            || ctype.contains("scpls")
            || ctype.starts_with("text/")
            || path.ends_with(".m3u")
            || path.ends_with(".m3u8")
            || path.ends_with(".pls");
        if !playlist {
            return Ok(Source::Direct(Box::new(resp)));
        }
        // (relative addresses go from where the playlist really is, after redirects)
        let base = resp.get_url().to_string();
        let mut text = String::new();
        resp.into_reader()
            .take(1024 * 1024)
            .read_to_string(&mut text)?;
        if json {
            url =
                json_stream(&text).ok_or_else(|| anyhow::anyhow!("the answer names no stream"))?;
            continue;
        }
        if crate::hls::is_hls(&text) {
            return Ok(Source::Hls(match crate::hls::pick_variant(&base, &text) {
                Some(media) => media,
                None => base,
            }));
        }
        // .m3u: the first line that is an address; .pls: File1=address
        let next = text
            .lines()
            .map(|l| l.trim())
            .map(|l| {
                l.split_once('=')
                    .filter(|(k, _)| k.to_ascii_lowercase().starts_with("file"))
                    .map(|(_, v)| v.trim())
                    .unwrap_or(l)
            })
            .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('['))
            .find_map(|l| crate::hls::join(&base, l))
            .ok_or_else(|| anyhow::anyhow!("the playlist names no stream"))?;
        url = next;
    }
    anyhow::bail!("playlists nested too deep")
}

/// The stream address in a JSON answer: the first `.m3u8` address (else the first address
/// that is not a page or a picture), with JSON's escapes undone.
fn json_stream(text: &str) -> Option<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("http") {
        let s = &rest[i..];
        let end = s.find(['"', '\'', ' ', '\n', '<', '>']).unwrap_or(s.len());
        let raw = &s[..end];
        let u = raw
            .replace("\\/", "/")
            .replace("\\u0026", "&")
            .replace("\\u003d", "=")
            .replace("\\u003D", "=")
            .replace("&amp;", "&");
        if u.starts_with("http://") || u.starts_with("https://") {
            found.push(u);
        }
        rest = &s[end.max(4)..];
    }
    let path = |u: &String| {
        u.to_ascii_lowercase()
            .split('?')
            .next()
            .unwrap_or("")
            .to_string()
    };
    found
        .iter()
        .find(|u| path(u).ends_with(".m3u8"))
        .or_else(|| {
            found.iter().find(|u| {
                let p = path(u);
                [".mp3", ".aac", ".m3u", ".pls", ".ogg"]
                    .iter()
                    .any(|e| p.ends_with(e))
            })
        })
        .cloned()
}

fn play(agent: &ureq::Agent, buf: &StreamBuf, url: &str) -> anyhow::Result<()> {
    let resp = match resolve(agent, url)? {
        Source::Direct(r) => *r,
        Source::Hls(media) => return play_hls(agent, buf, media),
    };
    let ctype = resp.content_type().to_ascii_lowercase();
    let metaint = resp
        .header("icy-metaint")
        .and_then(|v| v.trim().parse::<usize>().ok());
    let name = resp
        .header("icy-name")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let reader: Box<dyn Read + Send + Sync> = Box::new(resp.into_reader());
    let title = Arc::new(parking_lot::Mutex::new(String::new()));
    let reader: Box<dyn Read + Send + Sync> = match metaint {
        Some(n) if n > 0 => Box::new(IcyReader {
            inner: reader,
            every: n,
            left: n,
            title: title.clone(),
        }),
        _ => reader,
    };
    // (a new connection: what the last one said of the station counts no longer)
    buf.set_meta(&name, "");
    let mss = MediaSourceStream::new(Box::new(ReadOnlySource::new(reader)), Default::default());
    let mut hint = Hint::new();
    if ctype.contains("mpeg") || ctype.contains("mp3") {
        hint.with_extension("mp3");
    } else if ctype.contains("aac") {
        hint.with_extension("aac");
    } else if ctype.contains("ogg") {
        hint.with_extension("ogg");
    }
    // AAC is read as ADTS straight away: probed, its frame headers pass for MPEG audio and
    // the MP3 reader takes it
    let format: Box<dyn FormatReader> = if ctype.contains("aac") {
        Box::new(symphonia::default::formats::AdtsReader::try_new(
            mss,
            &FormatOptions::default(),
        )?)
    } else {
        symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )?
            .format
    };
    decode(buf, format, &name, &title)
}

/// A live HLS station: its pieces joined into one ADTS stream, decoded as AAC.
fn play_hls(agent: &ureq::Agent, buf: &StreamBuf, media: String) -> anyhow::Result<()> {
    buf.set_meta("", "");
    let reader = crate::hls::HlsReader::new(agent.clone(), media);
    let mss = MediaSourceStream::new(Box::new(ReadOnlySource::new(reader)), Default::default());
    let format: Box<dyn FormatReader> = Box::new(symphonia::default::formats::AdtsReader::try_new(
        mss,
        &FormatOptions::default(),
    )?);
    decode(
        buf,
        format,
        "",
        &Arc::new(parking_lot::Mutex::new(String::new())),
    )
}

/// Decode a stream's sound into the buffer until it ends, the buffer is closed or it fails.
fn decode(
    buf: &StreamBuf,
    mut format: Box<dyn FormatReader>,
    name: &str,
    title: &Arc<parking_lot::Mutex<String>>,
) -> anyhow::Result<()> {
    let name = name.to_string();
    let track = format
        .default_track()
        .ok_or_else(|| anyhow::anyhow!("no audio in the stream"))?
        .clone();
    let mut decoder =
        symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
    let mut samples: Option<SampleBuffer<f32>> = None;
    let mut shown = String::new();
    loop {
        if buf.is_closed() {
            return Ok(());
        }
        while buf.buffered() > AHEAD && !buf.is_closed() {
            std::thread::sleep(Duration::from_millis(100));
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track.id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            // a damaged frame (a stream joined mid-frame, a glitch): skip it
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
        buf.push(
            spec.rate,
            data.chunks_exact(ch)
                .map(|f| if ch >= 2 { [f[0], f[1]] } else { [f[0], f[0]] }),
        );
        let now = {
            let t = title.lock();
            buf.set_meta(&name, &t);
            if t.is_empty() {
                name.clone()
            } else {
                t.clone()
            }
        };
        let status = if buf.is_playing() {
            now
        } else {
            "buffering …".to_string()
        };
        if status != shown {
            buf.set_status(status.clone());
            shown = status;
        }
    }
}

/// The sound of a stream with ICY metadata: every `every` bytes of sound the server puts
/// one length byte (×16) and that many bytes of `StreamTitle='…';` text.
struct IcyReader {
    inner: Box<dyn Read + Send + Sync>,
    every: usize,
    left: usize,
    title: Arc<parking_lot::Mutex<String>>,
}

impl Read for IcyReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            let mut len = [0u8; 1];
            self.inner.read_exact(&mut len)?;
            let n = len[0] as usize * 16;
            if n > 0 {
                let mut meta = vec![0u8; n];
                self.inner.read_exact(&mut meta)?;
                let text = String::from_utf8_lossy(&meta);
                if let Some(start) = text.find("StreamTitle='") {
                    let rest = &text[start + 13..];
                    let end = rest.find("';").unwrap_or(rest.len());
                    *self.title.lock() = rest[..end].trim().to_string();
                }
            }
            self.left = self.every;
        }
        let want = out.len().min(self.left);
        let got = self.inner.read(&mut out[..want])?;
        self.left -= got;
        Ok(got)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_answer_names_its_m3u8() {
        let t = r#"{"channel_item":[{"service_url":"https:\/\/2fm.example\/2fm_192_1.m3u8?Policy=a&Key=b","img":"https:\/\/x.example\/a.png"}]}"#;
        assert_eq!(
            json_stream(t).as_deref(),
            Some("https://2fm.example/2fm_192_1.m3u8?Policy=a&Key=b")
        );
        assert_eq!(json_stream(r#"{"a":"https://x.example/p.html"}"#), None);
    }

    /// Live stations, decoded for a while: `RADIO_LIVE="url url …" RADIO_SECS=40 cargo test
    /// -p omsi-audio --lib live_stations -- --ignored --nocapture`. Each must give at least as
    /// many seconds of sound as the time it ran (live, nothing missing between the pieces).
    #[test]
    #[ignore]
    fn live_stations() {
        let urls = std::env::var("RADIO_LIVE").unwrap_or_default();
        let secs: f32 = std::env::var("RADIO_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(30.0);
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(8))
            .timeout_read(Duration::from_secs(15))
            .user_agent("openOMSI-test")
            .build();
        let mut bad = Vec::new();
        for url in urls.split_whitespace() {
            let t0 = std::time::Instant::now();
            let res = (|| -> anyhow::Result<(f64, u32, u32, f32)> {
                let mut format: Box<dyn FormatReader> = match resolve(&agent, url)? {
                    Source::Hls(media) => {
                        let r = crate::hls::HlsReader::new(agent.clone(), media);
                        let mss = MediaSourceStream::new(
                            Box::new(ReadOnlySource::new(r)),
                            Default::default(),
                        );
                        Box::new(symphonia::default::formats::AdtsReader::try_new(
                            mss,
                            &FormatOptions::default(),
                        )?)
                    }
                    Source::Direct(_) => anyhow::bail!("not HLS"),
                };
                let track = format.default_track().unwrap().clone();
                let mut dec = symphonia::default::get_codecs()
                    .make(&track.codec_params, &DecoderOptions::default())?;
                let (mut frames, mut rate, mut ch, mut errs, mut peak) =
                    (0u64, 0u32, 0u32, 0u32, 0f32);
                while t0.elapsed().as_secs_f32() < secs {
                    let p = format.next_packet()?;
                    match dec.decode(&p) {
                        Ok(d) => {
                            let spec = *d.spec();
                            rate = spec.rate;
                            ch = spec.channels.count() as u32;
                            frames += d.frames() as u64;
                            let mut sb = SampleBuffer::<f32>::new(d.capacity() as u64, spec);
                            sb.copy_interleaved_ref(d);
                            peak = sb.samples().iter().fold(peak, |m, s| m.max(s.abs()));
                        }
                        Err(symphonia::core::errors::Error::DecodeError(_)) => errs += 1,
                        Err(e) => return Err(e.into()),
                    }
                }
                Ok((
                    frames as f64 / rate.max(1) as f64,
                    rate,
                    ch,
                    peak + errs as f32 * 0.0,
                ))
            })();
            let wall = t0.elapsed().as_secs_f32();
            match res {
                Ok((sound, rate, ch, peak)) => {
                    println!(
                        "{url}\n  {wall:.1} s run: {sound:.1} s of sound, {rate} Hz x{ch}, peak {peak:.2}"
                    );
                    if (sound as f32) < wall - 1.0 || peak < 0.01 {
                        bad.push(url.to_string());
                    }
                }
                Err(e) => {
                    println!("{url}\n  failed after {wall:.1} s: {e}");
                    bad.push(url.to_string());
                }
            }
        }
        assert!(
            bad.is_empty(),
            "stations that did not play through: {bad:?}"
        );
    }
}
