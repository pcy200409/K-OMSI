//! K-OMSI (patch/html-video-stream): videos from the network, `<video src="https://...">`.
//!
//! * A link to a media file or a live stream (`.m3u8` HLS, `.mp4` ...) is opened by `ffmpeg`;
//!   any other link (a YouTube video or live, a broadcaster's page) is first turned into
//!   media links by `yt-dlp` (YouTube gives its pictures and its sound as two streams, which
//!   ffmpeg joins). Both programs are looked for beside the game (also in its `tools`
//!   folder) and then on the `PATH`; without them the link cannot be played.
//! * ffmpeg hands over one AVI stream on its standard output: frames already at the size of
//!   the element (RGBA, 30 per second, the picture fitted with black bars) and the sound
//!   (48 kHz stereo float). Media Foundation's source reader cannot open HLS at all.
//! * The thread here keeps the pace: it reads no further than [`AHEAD_S`] before the time
//!   of a frame, so ffmpeg (and the download) waits; a live stream starts some seconds
//!   behind its edge and keeps that as its buffer. The sound goes into the [`SoundSlot`]
//!   that much ahead of its pictures, which is what the mixer gathers before it plays
//!   ([`new_sound`]), so both come out together.
//! * A stall (the network) moves the clock on instead of racing through what was missed.
//!   A live stream that ends or breaks is opened again; a video that ends sends
//!   [`Msg::End`] (or starts again when it loops). [`Cmd::Seek`] starts ffmpeg again at
//!   that point (a live stream: at its edge).

use super::*;
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Frames per second handed over.
pub const FPS: f64 = 30.0;
/// Sample rate of the sound.
pub const RATE: u32 = 48_000;
/// Seconds the reading stays ahead of the pictures; the sound is pushed this early and the
/// mixer gathers as much before it plays.
pub const AHEAD_S: f64 = 0.3;
/// More sound than this waiting (nobody plays it, e.g. without a sound device) is dropped.
const SOUND_MAX: f32 = 2.0;
/// Behind the clock by more than this (s): the clock moves on.
const STALL_S: f64 = 1.0;
/// Media links (yt-dlp) are reused this long.
const RESOLVE_KEEP: Duration = Duration::from_secs(30 * 60);
/// A link that gave no picture this many times in a row counts as broken.
const TRIES: u32 = 3;

/// Where the sound of a network video goes: the stream the page wants heard now, or none
/// (muted, paused). The decoding thread drops the sound while it is empty.
pub type SoundSlot = Arc<Mutex<Option<Arc<StreamBuf>>>>;

/// Whether `src` is a network link (`http://`, `https://`).
pub fn is_url(src: &str) -> bool {
    let s = src.trim().to_ascii_lowercase();
    s.starts_with("http://") || s.starts_with("https://")
}

/// A stream for the sound of a network video, buffered as this module expects.
pub fn new_sound() -> Sound {
    Sound { stream: Arc::new(StreamBuf::with_buffering(RATE as usize * 4, AHEAD_S as f32, 0.2, 1.0)) }
}

/// Start playing `url` from `at` (s; ignored for a live stream) on threads of their own,
/// frames at `size`, the sound into `sound`. The threads (and ffmpeg) end when the receiver
/// is dropped.
pub fn spawn_url(url: String, size: (u32, u32), looping: bool, at: f64, sound: SoundSlot) -> Option<(Sender<Cmd>, Receiver<Msg>)> {
    let (ctx, crx) = mpsc::channel();
    let (mtx, mrx) = mpsc::sync_channel(AHEAD);
    std::thread::Builder::new()
        .name("htmltexture stream".into())
        .spawn(move || Stream { url, size, looping, sound, cmds: crx, out: mtx, epoch: 0 }.run(at))
        .ok()?;
    Some((ctx, mrx))
}

/// What a link stands for: the media links ffmpeg opens.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Resolved {
    pub(crate) inputs: Vec<String>,
    pub(crate) live: bool,
    /// Length (s), 0 when unknown.
    pub(crate) duration: f64,
}

/// Whether ffmpeg can open the link itself (a media file or a playlist) instead of asking
/// yt-dlp what it stands for.
pub(crate) fn is_media_link(url: &str) -> bool {
    let l = url.to_ascii_lowercase();
    let path = l.split(['?', '#']).next().unwrap_or("");
    const EXT: [&str; 14] = [".m3u8", ".m3u", ".mpd", ".mp4", ".m4v", ".mov", ".ts", ".webm", ".mkv", ".flv", ".avi", ".mp3", ".aac", ".m4a"];
    EXT.iter().any(|e| path.ends_with(e)) || l.contains(".m3u8") || l.contains("/manifest/hls")
}

/// The answer of `yt-dlp --print is_live --print duration --print urls`.
pub(crate) fn parse_ytdlp(out: &str) -> Option<Resolved> {
    let mut lines = out.lines().map(str::trim).filter(|l| !l.is_empty());
    let live = lines.next()?.eq_ignore_ascii_case("true");
    let duration = lines.next()?.parse::<f64>().ok().filter(|d| d.is_finite() && *d > 0.0).unwrap_or(0.0);
    let inputs: Vec<String> = lines.filter(|l| is_url(l)).map(str::to_string).collect();
    (!inputs.is_empty()).then_some(Resolved { inputs, live, duration: if live { 0.0 } else { duration } })
}

/// The command line of ffmpeg: every input from `at` (unless live), the first input's
/// pictures and the last input's sound (when there is one) into one AVI stream.
pub(crate) fn ffmpeg_args(r: &Resolved, at: f64, size: (u32, u32)) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-v", "error"].iter().map(|s| s.to_string()).collect();
    for i in &r.inputs {
        if at > 0.05 && !r.live {
            a.extend(["-ss".into(), format!("{at:.3}")]);
        }
        if is_url(i) {
            // (a network read that hangs gives up after 15 s, then the stream is opened again)
            a.extend(["-rw_timeout".into(), "15000000".into()]);
        }
        a.extend(["-i".into(), i.clone()]);
    }
    let (w, h) = (size.0.max(2), size.1.max(2));
    a.extend(["-map".into(), "0:v:0".into(), "-map".into(), format!("{}:a:0?", r.inputs.len().saturating_sub(1))]);
    a.extend([
        "-vf".into(),
        format!("scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:-1:-1:color=black,setsar=1,fps={FPS}"),
        "-pix_fmt".into(),
        "rgba".into(),
        "-c:v".into(),
        "rawvideo".into(),
        "-af".into(),
        format!("aresample={RATE}:async=1:first_pts=0"),
        "-ac".into(),
        "2".into(),
        "-c:a".into(),
        "pcm_f32le".into(),
        "-f".into(),
        "avi".into(),
        "pipe:1".into(),
    ]);
    a
}

/// A program beside the game (or in its `tools` folder, or where winget puts its links),
/// else its bare name for the `PATH`.
fn tool(name: &str) -> std::path::PathBuf {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut dirs = Vec::new();
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        dirs.push(d.join("tools"));
        dirs.push(d);
    }
    if let Some(l) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(std::path::PathBuf::from(l).join("Microsoft").join("WinGet").join("Links"));
    }
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file()).unwrap_or_else(|| file.into())
}

fn command(name: &str) -> Command {
    let mut c = Command::new(tool(name));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // (no console window pops up)
        c.creation_flags(0x0800_0000);
    }
    c
}

/// What `url` stands for: asked of yt-dlp (kept for a while) unless ffmpeg opens it itself.
fn resolve(url: &str, fresh: bool) -> Resolved {
    static KEPT: Mutex<Option<HashMap<String, (Instant, Resolved)>>> = Mutex::new(None);
    let direct = Resolved { inputs: vec![url.to_string()], live: false, duration: 0.0 };
    if is_media_link(url) {
        return direct;
    }
    if !fresh {
        if let Some((when, r)) = KEPT.lock().unwrap().get_or_insert_with(HashMap::new).get(url) {
            if when.elapsed() < RESOLVE_KEEP {
                return r.clone();
            }
        }
    }
    let out = command("yt-dlp")
        .args(["--no-warnings", "--no-playlist", "-f", "bv*[height<=720][vcodec^=avc1]+ba/b[height<=720]/bv*+ba/b", "--print", "is_live", "--print", "duration", "--print", "urls", url])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    match out {
        Ok(o) => match parse_ytdlp(&String::from_utf8_lossy(&o.stdout)) {
            Some(r) => {
                log::info!("htmltexture: stream {url}: {} media link(s){}", r.inputs.len(), if r.live { ", live" } else { "" });
                KEPT.lock().unwrap().get_or_insert_with(HashMap::new).insert(url.to_string(), (Instant::now(), r.clone()));
                r
            }
            None => {
                let err = String::from_utf8_lossy(&o.stderr);
                log::warn!("htmltexture: stream {url}: yt-dlp gave no media link ({}), ffmpeg tries it as it is", err.lines().last().unwrap_or("").trim());
                direct
            }
        },
        Err(e) => {
            log::warn!("htmltexture: stream {url}: yt-dlp cannot be started ({e}), ffmpeg tries it as it is");
            direct
        }
    }
}

/// A piece of the AVI stream.
enum Chunk {
    Video(Vec<u8>),
    Audio(Vec<u8>),
}

/// Read the AVI stream of `r` into chunks until it ends or `tx` is dropped. Headers,
/// indexes and padding are skipped; `RIFF`/`LIST` are entered (their sizes are unknown on a
/// pipe).
fn read_avi(mut r: impl Read, tx: SyncSender<Chunk>) {
    let mut head = [0u8; 8];
    loop {
        if r.read_exact(&mut head).is_err() {
            return;
        }
        let id = [head[0], head[1], head[2], head[3]];
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        if &id == b"RIFF" || &id == b"LIST" {
            let mut kind = [0u8; 4];
            if r.read_exact(&mut kind).is_err() {
                return;
            }
            // (the headers of the streams are known: they are what ffmpeg was asked for)
            continue;
        }
        let media = id[0].is_ascii_digit() && id[1].is_ascii_digit() && (&id[2..] == b"dc" || &id[2..] == b"db" || &id[2..] == b"wb");
        if size > 64 << 20 {
            log::warn!("htmltexture: stream: a broken AVI chunk ({size} bytes)");
            return;
        }
        let mut data = vec![0u8; size + (size & 1)];
        if r.read_exact(&mut data).is_err() {
            return;
        }
        data.truncate(size);
        if media {
            let c = if &id[2..] == b"wb" { Chunk::Audio(data) } else { Chunk::Video(data) };
            if tx.send(c).is_err() {
                return;
            }
        }
    }
}

/// ffmpeg running for one stretch of the stream.
struct Run {
    child: Child,
    chunks: Receiver<Chunk>,
    /// Frames read so far and the clock of frame 0.
    frames: u64,
    t0: Option<Instant>,
    /// Where frame 0 stands on the player's timeline (s).
    at: f64,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Stream {
    url: String,
    size: (u32, u32),
    looping: bool,
    sound: SoundSlot,
    cmds: Receiver<Cmd>,
    out: SyncSender<Msg>,
    epoch: u32,
}

/// How a stretch ended.
enum Stop {
    /// The page is gone.
    Gone,
    /// Seek to (s).
    Seek(f64),
    /// ffmpeg ended (or broke); with pictures shown or not.
    Ended { pictures: bool },
}

impl Stream {
    fn run(mut self, mut at: f64) {
        let mut r = resolve(&self.url, false);
        if self.out.send(Msg::Info { duration: r.duration }).is_err() {
            return;
        }
        let mut misses = 0;
        loop {
            let stop = match self.start(&r, at) {
                Some(run) => self.play(run),
                None => Stop::Ended { pictures: false },
            };
            match stop {
                Stop::Gone => return,
                Stop::Seek(to) => at = to,
                Stop::Ended { pictures } => {
                    misses = if pictures { 0 } else { misses + 1 };
                    if !r.live && pictures {
                        if self.looping {
                            at = 0.0;
                            continue;
                        }
                        let _ = self.out.send(Msg::End { epoch: self.epoch });
                        // wait for a seek (play again) or the end of the page
                        match self.wait_cmd(None) {
                            Some(to) => at = to,
                            None => return,
                        }
                        continue;
                    }
                    if misses >= TRIES {
                        log::warn!("htmltexture: stream {} gives no picture, given up", self.url);
                        let _ = self.out.send(Msg::Failed);
                        return;
                    }
                    // a live stream that broke (or a link that did not open): again after a
                    // pause, with fresh media links
                    if self.wait_cmd(Some(Duration::from_secs(2 * misses.max(1) as u64))).is_none() && self.gone(r.duration) {
                        return;
                    }
                    r = resolve(&self.url, true);
                    at = 0.0;
                }
            }
        }
    }

    /// Whether the page is gone (its receiver dropped); tells the length again.
    fn gone(&self, duration: f64) -> bool {
        matches!(self.out.try_send(Msg::Info { duration }), Err(TrySendError::Disconnected(_)))
    }

    /// Take commands until a seek (its point), or until `wait` passed (`None`) or the page
    /// is gone (`None`).
    fn wait_cmd(&mut self, wait: Option<Duration>) -> Option<f64> {
        let until = wait.map(|w| Instant::now() + w);
        loop {
            let c = match until {
                Some(u) => match self.cmds.recv_timeout(u.saturating_duration_since(Instant::now())) {
                    Ok(c) => c,
                    Err(_) => return None,
                },
                None => self.cmds.recv().ok()?,
            };
            match c {
                Cmd::Seek { to, epoch } => {
                    self.epoch = epoch;
                    return Some(to);
                }
                Cmd::Size(w, h) => self.size = (w, h),
                Cmd::Loop(l) => self.looping = l,
            }
        }
    }

    fn start(&self, r: &Resolved, at: f64) -> Option<Run> {
        let args = ffmpeg_args(r, at, self.size);
        let mut child = match command("ffmpeg").args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) => {
                log::warn!("htmltexture: stream {} cannot be played: ffmpeg cannot be started ({e})", self.url);
                return None;
            }
        };
        let stdout = child.stdout.take()?;
        let (tx, rx) = mpsc::sync_channel(8);
        std::thread::Builder::new().name("htmltexture stream read".into()).spawn(move || read_avi(std::io::BufReader::with_capacity(1 << 20, stdout), tx)).ok()?;
        if let Some(err) = child.stderr.take() {
            let url = self.url.clone();
            let _ = std::thread::Builder::new().name("htmltexture stream log".into()).spawn(move || {
                let mut s = String::new();
                let _ = std::io::BufReader::new(err).read_to_string(&mut s);
                for l in s.lines().filter(|l| !l.trim().is_empty()).take(5) {
                    log::warn!("htmltexture: stream {url}: ffmpeg: {}", l.trim());
                }
            });
        }
        log::info!("htmltexture: stream {} plays at {}x{}{}", self.url, self.size.0, self.size.1, if at > 0.05 && !r.live { format!(" from {at:.1}s") } else { String::new() });
        Some(Run { child, chunks: rx, frames: 0, t0: None, at: if r.live { 0.0 } else { at } })
    }

    /// Hand over the stretch `run` at its pace until it ends or a command ends it.
    fn play(&mut self, mut run: Run) -> Stop {
        let frame_bytes = self.size.0 as usize * self.size.1 as usize * 4;
        let mut waiting: VecDeque<(Instant, Frame, f64)> = VecDeque::new();
        loop {
            // commands
            loop {
                match self.cmds.try_recv() {
                    Ok(Cmd::Seek { to, epoch }) => {
                        self.epoch = epoch;
                        return Stop::Seek(to);
                    }
                    Ok(Cmd::Size(w, h)) => {
                        if (w, h) != self.size {
                            self.size = (w, h);
                            let at = run.at + run.frames as f64 / FPS;
                            return Stop::Seek(at);
                        }
                    }
                    Ok(Cmd::Loop(l)) => self.looping = l,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Stop::Gone,
                }
            }
            // frames whose time has come
            let now = Instant::now();
            while waiting.front().is_some_and(|w| w.0 <= now) {
                let (_, frame, t) = waiting.pop_front().unwrap();
                match self.out.try_send(Msg::Frame { frame, t, epoch: self.epoch }) {
                    // (the page did not take the last ones: it is not drawn now)
                    Ok(()) | Err(TrySendError::Full(_)) => {}
                    Err(TrySendError::Disconnected(_)) => return Stop::Gone,
                }
            }
            // read on while within AHEAD_S of the next frame's time
            let next_due = run.t0.map(|t0| t0 + Duration::from_secs_f64(run.frames as f64 / FPS));
            let read_from = next_due.map(|d| d.checked_sub(Duration::from_secs_f64(AHEAD_S)).unwrap_or(d));
            let wait = match read_from {
                Some(r) if r > now => Some(r - now),
                _ => None,
            };
            if let Some(w) = wait {
                let w = waiting.front().map_or(w, |f| w.min(f.0.saturating_duration_since(now)));
                std::thread::sleep(w.min(Duration::from_millis(20)));
                continue;
            }
            match run.chunks.recv_timeout(Duration::from_millis(50)) {
                Ok(Chunk::Audio(b)) => self.push_sound(&b),
                Ok(Chunk::Video(b)) => {
                    if b.len() != frame_bytes {
                        continue;
                    }
                    let now = Instant::now();
                    let t0 = *run.t0.get_or_insert_with(|| now + Duration::from_secs_f64(AHEAD_S));
                    let mut due = t0 + Duration::from_secs_f64(run.frames as f64 / FPS);
                    if now > due + Duration::from_secs_f64(STALL_S) {
                        // stalled (the network): the clock moves on to now
                        let late = now - due + Duration::from_secs_f64(AHEAD_S);
                        run.t0 = Some(t0 + late);
                        due += late;
                        log::debug!("htmltexture: stream {}: {:.1}s late, the clock moves on", self.url, late.as_secs_f64());
                    }
                    let t = run.at + run.frames as f64 / FPS;
                    run.frames += 1;
                    waiting.push_back((due, Frame { w: self.size.0, h: self.size.1, rgba: b }, t));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    // ffmpeg ended: show what is left, then say so
                    for (due, frame, t) in waiting.drain(..) {
                        std::thread::sleep(due.saturating_duration_since(Instant::now()));
                        if let Err(TrySendError::Disconnected(_)) = self.out.try_send(Msg::Frame { frame, t, epoch: self.epoch }) {
                            return Stop::Gone;
                        }
                    }
                    let ok = run.child.wait().map(|s| s.success()).unwrap_or(false);
                    if !ok {
                        log::warn!("htmltexture: stream {} broke off after {:.1}s", self.url, run.frames as f64 / FPS);
                    }
                    return Stop::Ended { pictures: run.frames > 0 };
                }
            }
        }
    }

    /// Sound (float stereo) into the stream the page wants heard, if any.
    fn push_sound(&self, bytes: &[u8]) {
        let Some(s) = self.sound.lock().unwrap().clone() else { return };
        if s.is_closed() || s.buffered() > SOUND_MAX {
            return;
        }
        let f = |i: usize| f32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        s.push(RATE, bytes.chunks_exact(8).enumerate().map(|(k, _)| [f(k * 8), f(k * 8 + 4)]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert!(is_url("https://www.youtube.com/watch?v=x"));
        assert!(is_url(" HTTP://a/b.mp4"));
        assert!(!is_url("video/clip.mp4"));
        assert!(!is_url("file:///c/a.mp4"));
        assert!(is_media_link("https://a.b/live/playlist.m3u8?token=1"));
        assert!(is_media_link("https://a.b/clip.MP4"));
        assert!(is_media_link("https://manifest.googlevideo.com/api/manifest/hls_playlist/expire/1/x"));
        assert!(!is_media_link("https://www.youtube.com/@ytnnews24/live"));
        assert!(!is_media_link("https://youtu.be/abc"));
    }

    #[test]
    fn ytdlp_answers() {
        let live = "True\nNA\nhttps://m/v.m3u8\nhttps://m/a.m3u8\n";
        assert_eq!(parse_ytdlp(live), Some(Resolved { inputs: vec!["https://m/v.m3u8".into(), "https://m/a.m3u8".into()], live: true, duration: 0.0 }));
        let vod = "False\r\n635\r\nhttps://r/videoplayback?a=1\r\n";
        assert_eq!(parse_ytdlp(vod), Some(Resolved { inputs: vec!["https://r/videoplayback?a=1".into()], live: false, duration: 635.0 }));
        assert_eq!(parse_ytdlp("False\n10\n"), None);
        assert_eq!(parse_ytdlp(""), None);
    }

    #[test]
    fn ffmpeg_command() {
        let two = Resolved { inputs: vec!["https://v".into(), "https://a".into()], live: false, duration: 60.0 };
        let a = ffmpeg_args(&two, 12.5, (960, 540)).join(" ");
        assert!(a.contains("-ss 12.500 -rw_timeout 15000000 -i https://v -ss 12.500 -rw_timeout 15000000 -i https://a"), "{a}");
        assert!(a.contains("-map 0:v:0 -map 1:a:0?"), "{a}");
        assert!(a.contains("scale=960:540:force_original_aspect_ratio=decrease,pad=960:540"), "{a}");
        assert!(a.ends_with("-f avi pipe:1"), "{a}");
        let live = Resolved { inputs: vec!["https://l.m3u8".into()], live: true, duration: 0.0 };
        let a = ffmpeg_args(&live, 30.0, (64, 36)).join(" ");
        assert!(!a.contains("-ss"), "{a}");
        assert!(a.contains("-map 0:v:0 -map 0:a:0?"), "{a}");
    }

    /// An AVI stream as ffmpeg writes it on a pipe (sizes of RIFF/LIST unknown).
    #[test]
    fn avi_chunks() {
        let mut d = Vec::new();
        let chunk = |d: &mut Vec<u8>, id: &[u8], data: &[u8]| {
            d.extend_from_slice(id);
            d.extend_from_slice(&(data.len() as u32).to_le_bytes());
            d.extend_from_slice(data);
            if data.len() & 1 == 1 {
                d.push(0);
            }
        };
        d.extend_from_slice(b"RIFF\xff\xff\xff\xffAVI LIST\x10\x00\x00\x00hdrl");
        chunk(&mut d, b"avih", &[0; 8]);
        chunk(&mut d, b"JUNK", &[0; 5]);
        d.extend_from_slice(b"LIST\xff\xff\xff\xffmovi");
        chunk(&mut d, b"00dc", &[1, 2, 3, 4]);
        chunk(&mut d, b"01wb", &[9; 8]);
        chunk(&mut d, b"ix00", &[7; 3]);
        d.extend_from_slice(b"RIFF\xff\xff\xff\xffAVIXLIST\xff\xff\xff\xffmovi");
        chunk(&mut d, b"00db", &[5, 6, 7, 8]);
        let (tx, rx) = mpsc::sync_channel(16);
        read_avi(&d[..], tx);
        let got: Vec<(bool, Vec<u8>)> = rx.iter().map(|c| match c {
            Chunk::Video(b) => (true, b),
            Chunk::Audio(b) => (false, b),
        }).collect();
        assert_eq!(got, vec![(true, vec![1, 2, 3, 4]), (false, vec![9; 8]), (true, vec![5, 6, 7, 8])]);
    }

    /// A real stream through ffmpeg: `STREAM_URL=<link> cargo test -p omsi-media --lib
    /// net::tests::live -- --ignored --nocapture` (needs ffmpeg, and yt-dlp for pages).
    #[test]
    #[ignore]
    fn live() {
        let url = std::env::var("STREAM_URL").expect("STREAM_URL");
        let secs: f64 = std::env::var("STREAM_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(15.0);
        let slot: SoundSlot = Arc::new(Mutex::new(None));
        let snd = new_sound();
        *slot.lock().unwrap() = Some(snd.stream.clone());
        let (_tx, rx) = spawn_url(url, (320, 180), false, 0.0, slot).unwrap();
        let start = Instant::now();
        let (mut n, mut first, mut last_t) = (0u32, None, 0.0);
        while start.elapsed().as_secs_f64() < secs {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Msg::Frame { frame, t, .. }) => {
                    assert_eq!((frame.w, frame.h, frame.rgba.len()), (320, 180, 320 * 180 * 4));
                    first.get_or_insert(start.elapsed().as_secs_f64());
                    n += 1;
                    last_t = t;
                }
                Ok(Msg::Info { duration }) if duration >= 0.0 => println!("duration {duration}"),
                Ok(Msg::Failed) => panic!("failed"),
                Ok(Msg::End { .. }) => break,
                _ => {}
            }
        }
        let first = first.expect("no frame");
        let rate = n as f64 / (start.elapsed().as_secs_f64() - first);
        println!("first frame {first:.1}s, {n} frames, {rate:.1}/s, last t {last_t:.1}, sound pushed {:.1}s waiting", snd.stream.buffered());
        assert!(rate > 24.0, "{rate}/s");
    }
}
