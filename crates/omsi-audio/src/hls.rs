//! HTTP Live Streaming (HLS) for the internet radio: a live station given as an `.m3u8`
//! playlist, as the Korean broadcasters (KBS, MBC, SBS, TBN …) and many others send it. The
//! playlist names short pieces of sound (a few seconds each) and is fetched again and again
//! for the new ones; the pieces are AAC, either as ADTS frames (`.aac`, an ID3 tag in front)
//! or inside an MPEG transport stream (`.ts`). `HlsReader` joins them into one ADTS byte
//! stream, which the radio's ADTS reader then decodes like any AAC station.

use std::collections::VecDeque;
use std::io::Read;
use std::time::{Duration, Instant};

/// GET, and when an https address fails in the TLS handshake (a server that offers only the
/// old CBC ciphers our TLS does not speak, as MBC's stream address service), the same address
/// over plain http. (Radio sound only: nothing private goes over it.)
pub fn get(agent: &ureq::Agent, url: &str, icy: bool) -> Result<ureq::Response, ureq::Error> {
    let call = |u: &str| {
        let r = agent.get(u);
        if icy { r.set("Icy-MetaData", "1") } else { r }.call()
    };
    match call(url) {
        Err(ureq::Error::Transport(t))
            if url.starts_with("https://")
                && t.to_string().to_ascii_lowercase().contains("tls") =>
        {
            let plain = format!("http://{}", &url["https://".len()..]);
            log::info!("radio: {url}: TLS failed ({t}), trying http");
            call(&plain)
        }
        r => r,
    }
}

/// Whether a playlist's text is HLS (and not a plain .m3u list of addresses).
pub fn is_hls(text: &str) -> bool {
    text.contains("#EXT-X-")
}

/// An address in a playlist, read against the playlist's own address.
pub fn join(base: &str, rel: &str) -> Option<String> {
    let rel = rel.trim();
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return Some(rel.to_string());
    }
    url::Url::parse(base)
        .ok()?
        .join(rel)
        .ok()
        .map(|u| u.to_string())
}

/// A master playlist's variant with the most bandwidth (the best sound), or `None` when the
/// text is already a media playlist.
pub fn pick_variant(base: &str, text: &str) -> Option<String> {
    let mut best: Option<(u64, String)> = None;
    let mut lines = text.lines().map(str::trim);
    while let Some(l) = lines.next() {
        let Some(attrs) = l.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        let bw = attr(attrs, "BANDWIDTH")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let Some(uri) = lines
            .by_ref()
            .find(|l| !l.is_empty() && !l.starts_with('#'))
        else {
            break;
        };
        if best.as_ref().is_none_or(|(b, _)| bw > *b) {
            if let Some(u) = join(base, uri) {
                best = Some((bw, u));
            }
        }
    }
    best.map(|(_, u)| u)
}

fn attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    // KEY=value,KEY="quoted, value",…
    let mut rest = attrs;
    while !rest.is_empty() {
        let (k, after) = rest.split_once('=')?;
        let (v, next) = if let Some(q) = after.strip_prefix('"') {
            let end = q.find('"').unwrap_or(q.len());
            (
                &q[..end],
                q[end..].trim_start_matches('"').trim_start_matches(','),
            )
        } else {
            match after.split_once(',') {
                Some((v, n)) => (v, n),
                None => (after, ""),
            }
        };
        if k.trim().eq_ignore_ascii_case(key) {
            return Some(v.trim());
        }
        rest = next;
    }
    None
}

/// A media playlist: its pieces with their sequence numbers, the target piece length, and
/// whether the list is finished (`#EXT-X-ENDLIST`: not live).
#[derive(Debug, Default, PartialEq)]
pub struct Media {
    pub segments: Vec<(u64, String)>,
    pub target: f32,
    pub ended: bool,
}

pub fn parse_media(base: &str, text: &str) -> Media {
    let mut m = Media {
        target: 6.0,
        ..Default::default()
    };
    let mut seq = 0u64;
    for l in text.lines().map(str::trim) {
        if let Some(v) = l.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            seq = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = l.strip_prefix("#EXT-X-TARGETDURATION:") {
            m.target = v.trim().parse().unwrap_or(6.0);
        } else if l.starts_with("#EXT-X-ENDLIST") {
            m.ended = true;
        } else if !l.is_empty() && !l.starts_with('#') {
            if let Some(u) = join(base, l) {
                m.segments.push((seq, u));
            }
            seq += 1;
        }
    }
    m
}

/// A piece's bytes as ADTS: ID3 tags taken off the front, a transport stream unpacked.
pub fn to_adts(bytes: &[u8]) -> Vec<u8> {
    if looks_ts(bytes) {
        return ts_audio(bytes);
    }
    strip_id3(bytes).to_vec()
}

fn strip_id3(mut b: &[u8]) -> &[u8] {
    while b.len() >= 10 && &b[..3] == b"ID3" {
        let size = ((b[6] as usize & 0x7f) << 21)
            | ((b[7] as usize & 0x7f) << 14)
            | ((b[8] as usize & 0x7f) << 7)
            | (b[9] as usize & 0x7f);
        let footer = if b[5] & 0x10 != 0 { 10 } else { 0 };
        let n = (10 + size + footer).min(b.len());
        b = &b[n..];
    }
    b
}

const TS: usize = 188;

fn looks_ts(b: &[u8]) -> bool {
    b.len() >= TS * 2 && b[0] == 0x47 && b[TS] == 0x47
}

/// The audio of an MPEG transport stream: the payload of the PES packets of its AAC (ADTS)
/// stream. The stream is found through the PAT and PMT; failing those, the first PES stream
/// with an audio stream id is taken.
pub fn ts_audio(b: &[u8]) -> Vec<u8> {
    let mut pmt_pid: Option<u16> = None;
    let mut audio_pid: Option<u16> = None;
    let mut out = Vec::new();
    let mut in_pes = false;
    let mut start = 0;
    // (a packet stream may begin a few bytes off: find the first sync byte)
    while start < b.len() && b[start] != 0x47 {
        start += 1;
    }
    for p in b[start..].chunks_exact(TS) {
        if p[0] != 0x47 {
            continue;
        }
        let pusi = p[1] & 0x40 != 0;
        let pid = (((p[1] & 0x1f) as u16) << 8) | p[2] as u16;
        let afc = (p[3] >> 4) & 3;
        let mut off = 4;
        if afc == 2 || afc == 0 {
            continue; // no payload
        }
        if afc == 3 {
            off += 1 + p[4] as usize;
        }
        if off >= TS {
            continue;
        }
        let pay = &p[off..];
        if pid == 0 && pusi && pmt_pid.is_none() {
            pmt_pid = psi_section(pay).and_then(pat_first_program);
            continue;
        }
        if Some(pid) == pmt_pid && pusi && audio_pid.is_none() {
            audio_pid = psi_section(pay).and_then(pmt_aac_pid);
            continue;
        }
        if pusi {
            // a PES packet begins: 00 00 01, stream id, length, flags, header length
            if pay.len() >= 9 && pay[..3] == [0, 0, 1] {
                let sid = pay[3];
                if audio_pid.is_none() && pmt_pid.is_none() && (0xC0..=0xDF).contains(&sid) {
                    audio_pid = Some(pid);
                }
                if Some(pid) == audio_pid {
                    let h = 9 + pay[8] as usize;
                    in_pes = true;
                    if h < pay.len() {
                        out.extend_from_slice(&pay[h..]);
                    }
                    continue;
                }
            }
            if Some(pid) == audio_pid {
                in_pes = false;
            }
        } else if in_pes && Some(pid) == audio_pid {
            out.extend_from_slice(pay);
        }
    }
    out
}

/// A PSI section after the pointer field: table bytes up to its stated length.
fn psi_section(pay: &[u8]) -> Option<&[u8]> {
    let ptr = *pay.first()? as usize;
    let s = pay.get(1 + ptr..)?;
    if s.len() < 3 {
        return None;
    }
    let len = (((s[1] & 0x0f) as usize) << 8) | s[2] as usize;
    s.get(..(3 + len).min(s.len()))
}

fn pat_first_program(s: &[u8]) -> Option<u16> {
    // header 8 bytes, then (program number, pid) pairs of 4 bytes, CRC 4 at the end
    let body = s.get(8..s.len().checked_sub(4)?)?;
    body.chunks_exact(4)
        .find(|e| u16::from_be_bytes([e[0], e[1]]) != 0)
        .map(|e| (((e[2] & 0x1f) as u16) << 8) | e[3] as u16)
}

fn pmt_aac_pid(s: &[u8]) -> Option<u16> {
    let end = s.len().checked_sub(4)?;
    let pinfo = (((*s.get(10)? & 0x0f) as usize) << 8) | *s.get(11)? as usize;
    let mut i = 12 + pinfo;
    let mut any_audio = None;
    while i + 5 <= end {
        let st = s[i];
        let pid = (((s[i + 1] & 0x1f) as u16) << 8) | s[i + 2] as u16;
        let es = (((s[i + 3] & 0x0f) as usize) << 8) | s[i + 4] as usize;
        // 0x0F = AAC in ADTS; 0x03/0x04 = MPEG audio (kept as a fallback)
        if st == 0x0F {
            return Some(pid);
        }
        if (st == 0x03 || st == 0x04) && any_audio.is_none() {
            any_audio = Some(pid);
        }
        i += 5 + es;
    }
    any_audio
}

/// One ADTS byte stream out of a live HLS media playlist: the newest pieces first (a few
/// behind live, as players start), then each new piece as the playlist names it.
pub struct HlsReader {
    agent: ureq::Agent,
    media: String,
    next: Option<u64>,
    queue: VecDeque<(u64, String)>,
    cur: Vec<u8>,
    pos: usize,
    target: f32,
    ended: bool,
    last_load: Option<Instant>,
    fails: u32,
}

/// Pieces behind live to start with.
const START_BEHIND: usize = 3;

impl HlsReader {
    /// `media` = the address of a media playlist (a master playlist's variant already picked).
    pub fn new(agent: ureq::Agent, media: String) -> Self {
        Self {
            agent,
            media,
            next: None,
            queue: VecDeque::new(),
            cur: Vec::new(),
            pos: 0,
            target: 6.0,
            ended: false,
            last_load: None,
            fails: 0,
        }
    }

    fn reload(&mut self) -> std::io::Result<()> {
        if let Some(t) = self.last_load {
            // not more often than every half piece
            let wait = Duration::from_secs_f32((self.target * 0.5).clamp(0.5, 5.0));
            let since = t.elapsed();
            if since < wait {
                std::thread::sleep(wait - since);
            }
        }
        self.last_load = Some(Instant::now());
        let resp = get(&self.agent, &self.media, false).map_err(io)?;
        let base = resp.get_url().to_string();
        let mut text = String::new();
        resp.into_reader()
            .take(1024 * 1024)
            .read_to_string(&mut text)?;
        let m = parse_media(&base, &text);
        self.target = m.target.max(1.0);
        self.ended = m.ended;
        let first = m.segments.first().map(|s| s.0);
        let next = match self.next {
            Some(n) if first.is_some_and(|f| n >= f) => n,
            // the first load, or fallen behind what the server still keeps
            _ => {
                let skip = if self.ended {
                    0
                } else {
                    m.segments.len().saturating_sub(START_BEHIND)
                };
                m.segments.get(skip).map(|s| s.0).unwrap_or(0)
            }
        };
        for (seq, u) in m.segments {
            if seq >= next {
                self.queue.push_back((seq, u));
                self.next = Some(seq + 1);
            }
        }
        if self.next.is_none() {
            self.next = Some(next);
        }
        Ok(())
    }

    fn fetch(&mut self, url: &str) -> std::io::Result<Vec<u8>> {
        let resp = get(&self.agent, url, false).map_err(io)?;
        let mut bytes = Vec::new();
        resp.into_reader()
            .take(16 * 1024 * 1024)
            .read_to_end(&mut bytes)?;
        Ok(to_adts(&bytes))
    }
}

fn io(e: ureq::Error) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

impl Read for HlsReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.cur.len() {
            match self.queue.pop_front() {
                Some((_, u)) => match self.fetch(&u) {
                    Ok(b) => {
                        self.cur = b;
                        self.pos = 0;
                        self.fails = 0;
                    }
                    Err(e) => {
                        // a piece that will not come: go on with the next (a few in a row:
                        // the connection is gone, start over)
                        self.fails += 1;
                        log::warn!("radio HLS piece {u}: {e}");
                        if self.fails >= 3 {
                            return Err(e);
                        }
                    }
                },
                None if self.ended && self.last_load.is_some() => return Ok(0),
                None => {
                    if let Err(e) = self.reload() {
                        self.fails += 1;
                        if self.fails >= 3 {
                            return Err(e);
                        }
                    }
                }
            }
        }
        let n = out.len().min(self.cur.len() - self.pos);
        out[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-STREAM-INF:BANDWIDTH=65790,CODECS=\"mp4a.40.2\"\nlow/chunklist.m3u8?t=1\n#EXT-X-STREAM-INF:BANDWIDTH=146559,CODECS=\"mp4a.40.2\"\nchunklist.m3u8?token=abc&s=2\n";
    const MEDIA: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:844389\n#EXTINF:3.065,\nmedia_844389.aac\n#EXTINF:2.925,\nmedia_844390.aac\n#EXTINF:3.0,\nhttps://cdn.example/x/media_844391.aac?k=1\n";

    #[test]
    fn master_picks_the_best_variant_relative_to_the_playlist() {
        let v = pick_variant(
            "https://minisw.example/dsfm/_definst_/sfm.stream/playlist.m3u8?a=1",
            MASTER,
        );
        assert_eq!(
            v.as_deref(),
            Some("https://minisw.example/dsfm/_definst_/sfm.stream/chunklist.m3u8?token=abc&s=2")
        );
        assert!(pick_variant("https://a/b.m3u8", MEDIA).is_none());
        assert!(is_hls(MASTER) && is_hls(MEDIA) && !is_hls("http://a/b.mp3\n"));
    }

    #[test]
    fn media_playlist_numbers_and_joins_its_pieces() {
        let m = parse_media("https://h.example/s/chunklist.m3u8?x=1", MEDIA);
        assert_eq!(m.target, 4.0);
        assert!(!m.ended);
        assert_eq!(
            m.segments,
            vec![
                (844389, "https://h.example/s/media_844389.aac".to_string()),
                (844390, "https://h.example/s/media_844390.aac".to_string()),
                (
                    844391,
                    "https://cdn.example/x/media_844391.aac?k=1".to_string()
                ),
            ]
        );
    }

    #[test]
    fn id3_in_front_of_adts_is_taken_off() {
        let mut b = b"ID3\x04\x00\x00\x00\x00\x00\x05hello".to_vec();
        b.extend_from_slice(&[0xFF, 0xF1, 1, 2, 3]);
        assert_eq!(to_adts(&b), vec![0xFF, 0xF1, 1, 2, 3]);
    }

    fn packet(pid: u16, pusi: bool, cc: u8, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![0x47, ((pusi as u8) << 6) | (pid >> 8) as u8, pid as u8];
        let room = TS - 4;
        if payload.len() < room {
            // pad with an adaptation field of stuffing
            let af = room - payload.len();
            p.push(0x30 | (cc & 0x0f));
            p.push((af - 1) as u8);
            if af > 1 {
                p.push(0);
                p.extend(std::iter::repeat_n(0xFF, af - 2));
            }
        } else {
            p.push(0x10 | (cc & 0x0f));
        }
        p.extend_from_slice(&payload[..payload.len().min(room)]);
        assert_eq!(p.len(), TS);
        p
    }

    fn section(table: &[u8]) -> Vec<u8> {
        let mut s = vec![0u8]; // pointer field
        s.extend_from_slice(table);
        s.extend_from_slice(&[0, 0, 0, 0]); // CRC (not checked)
        let len = s.len() - 1 - 3;
        s[2] = 0xB0 | (len >> 8) as u8;
        s[3] = len as u8;
        s
    }

    #[test]
    fn transport_stream_gives_the_aac_pes_payload() {
        // PAT: program 1 -> PMT pid 0x1000; PMT: ID3 (0x15) on 0x102, AAC (0x0F) on 0x101
        let pat = section(&[0x00, 0, 0, 0, 1, 0xC1, 0, 0, 0, 1, 0xF0, 0x00]);
        let pmt = section(&[
            0x02, 0, 0, 0, 1, 0xC1, 0, 0, 0xE1, 0x01, 0xF0, 0x00, 0x15, 0xE1, 0x02, 0xF0, 0x00,
            0x0F, 0xE1, 0x01, 0xF0, 0x00,
        ]);
        let mut aac: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
        aac[0] = 0xFF;
        let mut pes = vec![0, 0, 1, 0xC0, 0, 0, 0x80, 0x80, 5, 1, 2, 3, 4, 5];
        pes.extend_from_slice(&aac[..150]);
        let mut ts = Vec::new();
        ts.extend(packet(0, true, 0, &pat));
        ts.extend(packet(0x1000, true, 0, &pmt));
        ts.extend(packet(
            0x102,
            true,
            0,
            &[0, 0, 1, 0xBD, 0, 0, 0x80, 0, 0, 9, 9, 9],
        ));
        ts.extend(packet(0x101, true, 0, &pes));
        ts.extend(packet(0x101, false, 1, &aac[150..]));
        assert!(looks_ts(&ts));
        assert_eq!(to_adts(&ts), aac);
    }
}
