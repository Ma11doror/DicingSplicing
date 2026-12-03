//! Editor cache of a source file: every frame as a JPEG in one file plus an index, and the whole
//! audio track as PCM. It is built once with ffmpeg; after that seeking and scrubbing need no
//! ffmpeg at all. The high frames, for a sharper preview, are a cache of their own beside it: the
//! same frames larger, without the sound.
//!
//! A JPEG has no alpha channel. The frame of a source with transparent parts is kept as a JPEG of two
//! pictures: its colours, as much of each as shows, and under them its alpha in gray.

use crate::core::tools;
use crate::media::probe::{MediaInfo, Rational};
use crate::media::Notify;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread;

/// Sample rate of the cached audio (interleaved stereo s16).
pub const AUDIO_RATE: u32 = 48_000;

/// Decoded audio of a source, available once the cache has it. Empty for silent sources.
pub type Pcm = Arc<OnceLock<Arc<Vec<i16>>>>;

/// Bump when the cache layout changes: older caches are rebuilt.
const VERSION: u32 = 1;
/// Frames are scaled down so that their shorter side is at most this: the low ones, and the high.
const LOW_SHORT_SIDE: u32 = 540;
const HIGH_SHORT_SIDE: u32 = 1080;
/// Sources above this frame rate are cached at half (or a quarter...) of it. The high frames are
/// as many as the low ones: the same frame numbers.
const FRAME_MAX_FPS: f64 = 30.5;
/// ffmpeg `-q:v` for the cached JPEGs: 2 is best, 31 is worst.
const LOW_JPEG_QUALITY: &str = "4";
const HIGH_JPEG_QUALITY: &str = "3";

const META_FILE: &str = "meta.json";
const FRAMES_FILE: &str = "frames.mjpeg";
const INDEX_FILE: &str = "frames.idx";
const AUDIO_FILE: &str = "audio.pcm";

/// How sharp a source's prepared frames are: the low ones, which every source gets and its sound
/// comes with, or the high ones, made when the preview asks for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Low,
    High,
}

impl Level {
    fn short_side(self) -> u32 {
        match self {
            Self::Low => LOW_SHORT_SIDE,
            Self::High => HIGH_SHORT_SIDE,
        }
    }

    fn jpeg_quality(self) -> &'static str {
        match self {
            Self::Low => LOW_JPEG_QUALITY,
            Self::High => HIGH_JPEG_QUALITY,
        }
    }

    /// What the name of the folder of the frames ends with.
    fn suffix(self) -> &'static str {
        match self {
            Self::Low => "",
            Self::High => HIGH_SUFFIX,
        }
    }
}

const HIGH_SUFFIX: &str = "-high";

/// Size and rate of the cached frames.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FrameFormat {
    pub fps: Rational,
    pub width: u32,
    pub height: u32,
    /// They have their alpha under their colours.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alpha: bool,
}

/// A JPEG that keeps all of its colours is made of squares this large.
const JPEG_SQUARE: u32 = 8;

impl FrameFormat {
    fn for_source(info: &MediaInfo, level: Level) -> Self {
        Self::scaled(info, (level.short_side() as f64 / info.width.min(info.height) as f64).min(1.0))
    }

    /// One frame of a source that fits in `max` pixels.
    pub fn fitting(info: &MediaInfo, max: [u32; 2]) -> Self {
        Self::scaled(info, (max[0] as f64 / info.width as f64).min(max[1] as f64 / info.height as f64))
    }

    fn scaled(info: &MediaInfo, scale: f64) -> Self {
        let mut fps = info.fps;
        while fps.as_f64() > FRAME_MAX_FPS {
            fps.den *= 2;
        }
        let even = |v: u32| (((v as f64 * scale) / 2.0).round() as u32 * 2).max(2);
        Self { fps, width: even(info.width), height: even(info.height), alpha: info.transparent() }
    }

    /// How far down a frame its alpha starts: under whole squares of the JPEG with the colours in
    /// them, so that the two don't blur into each other.
    pub fn alpha_row(&self) -> u32 {
        self.height.next_multiple_of(JPEG_SQUARE)
    }

    /// The ffmpeg filters that make such a frame out of a source's.
    pub fn filters(&self) -> String {
        let (w, h) = (self.width, self.height);
        if !self.alpha {
            return format!("scale={w}:{h}:flags=bicubic");
        }
        // The last row of the colours goes on down to the end of its squares. Scaled as they show:
        // the colour a transparent pixel happens to have does not get into those beside it.
        let more = self.alpha_row() - h;
        let down = if more > 0 { format!(",pad={w}:{}:0:0,fillborders=bottom={more}:mode=smear", self.alpha_row()) } else { String::new() };
        format!(
            "format=gbrap,premultiply=inplace=1,scale={w}:{h}:flags=bicubic,format=gbrap,split[c][m];\
             [m]alphaextract,format=yuvj444p[a];[c]format=gbrp{down},format=yuvj444p[k];[k][a]vstack"
        )
    }

    /// The pixels of the JPEGs. With alpha, every pixel has its own colour: shared by four, it would
    /// blur over the edges, and between the colours and the alpha.
    fn pixels(&self) -> &'static str {
        if self.alpha {
            "yuvj444p"
        } else {
            "yuvj420p"
        }
    }
}

/// Whether the high frames of a source would be no larger than its low ones: a small video's low
/// frames are as large as it is, and it has no high ones of its own.
pub fn high_is_low(info: &MediaInfo) -> bool {
    FrameFormat::for_source(info, Level::High) == FrameFormat::for_source(info, Level::Low)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Meta {
    version: u32,
    source: PathBuf,
    info: MediaInfo,
    format: FrameFormat,
    frames_complete: bool,
    audio_complete: bool,
}

/// Byte ranges of the frames in `frames.mjpeg`. Grows while the cache is being built.
#[derive(Default)]
pub struct FrameIndex(RwLock<Vec<(u64, u32)>>);

impl FrameIndex {
    pub fn get(&self, frame: usize) -> Option<(u64, u32)> {
        self.0.read().unwrap().get(frame).copied()
    }

    pub fn len(&self) -> usize {
        self.0.read().unwrap().len()
    }

    fn push(&self, offset: u64, len: u32) {
        self.0.write().unwrap().push((offset, len));
    }

    /// An index of `count` frames, as if they were prepared.
    #[cfg(test)]
    pub fn with_frames(count: usize) -> Self {
        Self(RwLock::new((0..count as u64).map(|i| (i * 100, 100)).collect()))
    }
}

pub enum CacheStatus {
    Ready,
    Building(f32),
    Failed(String),
}

pub struct MediaCache {
    pub source: PathBuf,
    pub dir: PathBuf,
    pub info: MediaInfo,
    pub format: FrameFormat,
    pub frames: Arc<FrameIndex>,
    pub audio: Pcm,
    build: Option<Build>,
}

type ChildSlot = Arc<Mutex<Option<Child>>>;

struct Build {
    shared: Arc<BuildShared>,
    children: Vec<ChildSlot>,
}

struct BuildShared {
    dir: PathBuf,
    cancelled: AtomicBool,
    state: Mutex<BuildState>,
    notify: Notify,
}

struct BuildState {
    meta: Meta,
    error: Option<String>,
}

impl MediaCache {
    /// Opens the cache for `source` in the folder `root`, starting a background build if there is
    /// no complete one.
    #[cfg(test)]
    pub fn open_in(root: &Path, source: &Path, level: Level, notify: Notify) -> Result<Self> {
        let info = crate::media::probe::probe(source)?;
        match Self::existing(root, source, &info, level) {
            Some(cache) => Ok(cache),
            None => Self::build_in(root, source, info, level, notify),
        }
    }

    /// The complete cache of `source` in the folder `root`, if there is one.
    pub fn existing(root: &Path, source: &Path, info: &MediaInfo, level: Level) -> Option<Self> {
        Self::load(source, &root.join(folder_name(source, level).ok()?), info, level)
    }

    /// Starts building the cache of `source` in the folder `root` in the background.
    pub fn build_in(root: &Path, source: &Path, info: MediaInfo, level: Level, notify: Notify) -> Result<Self> {
        Self::build(source, root.join(folder_name(source, level)?), info, level, notify)
    }

    pub fn frames_path(&self) -> PathBuf {
        self.dir.join(FRAMES_FILE)
    }

    pub fn status(&self) -> CacheStatus {
        let Some(build) = &self.build else { return CacheStatus::Ready };
        let state = build.shared.state.lock().unwrap();
        if let Some(error) = &state.error {
            return CacheStatus::Failed(error.clone());
        }
        if state.meta.frames_complete && state.meta.audio_complete {
            return CacheStatus::Ready;
        }
        let progress = self.frames.len() as f32 / self.expected_frames() as f32;
        CacheStatus::Building(progress.min(0.99))
    }

    /// Number of frames: exact once they are all cached, estimated from the duration before that.
    pub fn frame_count(&self) -> usize {
        let complete = self.build.as_ref().is_none_or(|b| b.shared.state.lock().unwrap().meta.frames_complete);
        if complete {
            self.frames.len().max(1)
        } else {
            self.expected_frames()
        }
    }

    fn expected_frames(&self) -> usize {
        ((self.info.duration * self.format.fps.as_f64()).ceil() as usize).max(1)
    }

    /// A complete cache from an earlier run, if there is one for exactly this source.
    fn load(source: &Path, dir: &Path, info: &MediaInfo, level: Level) -> Option<Self> {
        let meta: Meta = serde_json::from_slice(&fs::read(dir.join(META_FILE)).ok()?).ok()?;
        let complete = meta.frames_complete && meta.audio_complete;
        if meta.version != VERSION || !complete || &meta.info != info || meta.format != FrameFormat::for_source(info, level) {
            return None;
        }
        // Sound only: there are no frames to look for.
        let entries = if info.has_video() { read_index(&dir.join(INDEX_FILE)).ok()? } else { Vec::new() };
        if info.has_video() {
            let end = entries.last().map(|&(offset, len)| offset + len as u64)?;
            if fs::metadata(dir.join(FRAMES_FILE)).ok()?.len() != end {
                return None;
            }
        }
        // The high frames come without the sound: it is the low ones'.
        let sound = info.has_audio && level == Level::Low;
        let samples = if sound { pcm_from_bytes(&fs::read(dir.join(AUDIO_FILE)).ok()?) } else { Vec::new() };
        Some(Self {
            source: source.to_path_buf(),
            dir: dir.to_path_buf(),
            info: info.clone(),
            format: meta.format,
            frames: Arc::new(FrameIndex(RwLock::new(entries))),
            audio: Arc::new(OnceLock::from(Arc::new(samples))),
            build: None,
        })
    }

    fn build(source: &Path, dir: PathBuf, info: MediaInfo, level: Level, notify: Notify) -> Result<Self> {
        // Whatever is there is stale or incomplete.
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).with_context(|| format!("can't create the cache folder {}", dir.display()))?;
        let format = FrameFormat::for_source(&info, level);
        let sound = info.has_audio && level == Level::Low;
        let meta = Meta {
            version: VERSION,
            source: source.to_path_buf(),
            info: info.clone(),
            format,
            // Sound only: no frames to make.
            frames_complete: !info.has_video(),
            audio_complete: !sound,
        };
        write_meta(&dir, &meta)?;

        let shared = Arc::new(BuildShared {
            dir: dir.clone(),
            cancelled: AtomicBool::new(false),
            state: Mutex::new(BuildState { meta, error: None }),
            notify,
        });
        // Created before the processes start, so that dropping it on an error stops them.
        let mut cache = Self {
            source: source.to_path_buf(),
            dir,
            info,
            format,
            frames: Arc::default(),
            audio: Arc::default(),
            build: Some(Build { shared: shared.clone(), children: Vec::new() }),
        };

        if cache.info.has_video() {
            // An image is one frame.
            let filter = format!("fps={}/{}:start_time=0,{}", format.fps.num, format.fps.den, format.filters());
            let options = cache.info.picture_options();
            #[rustfmt::skip]
            let (child, stdout, stderr) = cache.spawn_ffmpeg(&options, &[
                "-map", "0:V:0", "-an", "-sn", "-dn",
                "-vf", &filter,
                "-c:v", "mjpeg", "-q:v", level.jpeg_quality(), "-pix_fmt", format.pixels(),
                "-f", "image2pipe", "pipe:1",
            ])?;
            let (job, frames) = (shared.clone(), cache.frames.clone());
            thread::spawn(move || {
                run_job(child, stdout, stderr, &job, |out| write_frames(out, &job, &frames), |meta| {
                    meta.frames_complete = true
                })
            });
        }

        if sound {
            // first_pts=0 pads with silence if the audio starts later than the video.
            let filter = format!("aresample={AUDIO_RATE}:async=1:first_pts=0");
            #[rustfmt::skip]
            let (child, stdout, stderr) = cache.spawn_ffmpeg(&[], &[
                "-map", "0:a:0", "-vn", "-sn", "-dn",
                "-af", &filter, "-ac", "2",
                "-c:a", "pcm_s16le", "-f", "s16le", "pipe:1",
            ])?;
            let (job, audio) = (shared, cache.audio.clone());
            thread::spawn(move || {
                run_job(child, stdout, stderr, &job, |out| read_audio(out, &job, &audio), |meta| {
                    meta.audio_complete = true
                })
            });
        } else {
            let _ = cache.audio.set(Arc::new(Vec::new()));
        }
        Ok(cache)
    }

    /// Runs ffmpeg on the source, opened with `options`.
    fn spawn_ffmpeg(&mut self, options: &[&str], args: &[&str]) -> Result<(ChildSlot, ChildStdout, ChildStderr)> {
        let mut child = tools::command(tools::FFMPEG)
            .args(["-v", "error", "-nostdin"])
            .args(options)
            .arg("-i")
            .arg(&self.source)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("failed to start ffmpeg")?;
        let stdout = child.stdout.take().context("ffmpeg has no stdout")?;
        let stderr = child.stderr.take().context("ffmpeg has no stderr")?;
        let slot = Arc::new(Mutex::new(Some(child)));
        if let Some(build) = &mut self.build {
            build.children.push(slot.clone());
        }
        Ok((slot, stdout, stderr))
    }
}

impl Drop for MediaCache {
    fn drop(&mut self) {
        let Some(build) = &self.build else { return };
        // The readers stop at the next chunk and close the pipe, so ffmpeg exits even when
        // `kill` only reaches a launcher shim (e.g. Chocolatey's) and not ffmpeg itself.
        build.shared.cancelled.store(true, Ordering::Relaxed);
        for slot in &build.children {
            if let Some(child) = slot.lock().unwrap().as_mut() {
                let _ = child.kill();
            }
        }
    }
}

/// Runs one ffmpeg job to the end and records the outcome in the build state.
fn run_job(
    child: ChildSlot,
    stdout: ChildStdout,
    stderr: ChildStderr,
    shared: &BuildShared,
    work: impl FnOnce(ChildStdout) -> Result<()>,
    mark_complete: fn(&mut Meta),
) {
    let errors = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = BufReader::new(stderr).read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let result = work(stdout);
    let status = child.lock().unwrap().take().map(|mut child| child.wait());
    let errors = errors.join().unwrap_or_default();
    if shared.cancelled.load(Ordering::Relaxed) {
        return;
    }

    let result = result.and_then(|()| match status {
        Some(Ok(status)) if status.success() => Ok(()),
        Some(Ok(_)) => Err(anyhow!("ffmpeg failed: {}", errors.lines().last().unwrap_or("no details"))),
        Some(Err(e)) => Err(e.into()),
        None => Err(anyhow!("ffmpeg was stopped")),
    });
    let mut state = shared.state.lock().unwrap();
    let result = result.and_then(|()| {
        mark_complete(&mut state.meta);
        write_meta(&shared.dir, &state.meta)
    });
    if let Err(e) = result {
        state.error.get_or_insert(format!("{e:#}"));
    }
    drop(state);
    (shared.notify)();
}

fn write_frames(out: ChildStdout, shared: &BuildShared, index: &FrameIndex) -> Result<()> {
    let mut file = File::create(shared.dir.join(FRAMES_FILE))?;
    let mut reader = JpegReader(BufReader::with_capacity(1 << 20, out));
    let mut jpeg = Vec::new();
    let mut offset = 0u64;
    while reader.next(&mut jpeg)? {
        if shared.cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        file.write_all(&jpeg)?;
        index.push(offset, jpeg.len() as u32);
        offset += jpeg.len() as u64;
        if index.len() % 10 == 1 {
            (shared.notify)();
        }
    }
    write_index(&shared.dir.join(INDEX_FILE), &index.0.read().unwrap())
}

fn read_audio(mut out: ChildStdout, shared: &BuildShared, audio: &Pcm) -> Result<()> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        if shared.cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let n = out.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    fs::write(shared.dir.join(AUDIO_FILE), &bytes)?;
    let _ = audio.set(Arc::new(pcm_from_bytes(&bytes)));
    Ok(())
}

fn pcm_from_bytes(bytes: &[u8]) -> Vec<i16> {
    bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
}

fn write_meta(dir: &Path, meta: &Meta) -> Result<()> {
    fs::write(dir.join(META_FILE), serde_json::to_vec_pretty(meta)?)?;
    Ok(())
}

fn write_index(path: &Path, entries: &[(u64, u32)]) -> Result<()> {
    let mut bytes = Vec::with_capacity(entries.len() * 12);
    for (offset, len) in entries {
        bytes.extend_from_slice(&offset.to_le_bytes());
        bytes.extend_from_slice(&len.to_le_bytes());
    }
    fs::write(path, bytes)?;
    Ok(())
}

fn read_index(path: &Path) -> Result<Vec<(u64, u32)>> {
    let bytes = fs::read(path)?;
    if bytes.len() % 12 != 0 {
        bail!("corrupt frame index");
    }
    Ok(bytes
        .chunks_exact(12)
        .map(|c| {
            let offset = u64::from_le_bytes(c[..8].try_into().unwrap());
            let len = u32::from_le_bytes(c[8..].try_into().unwrap());
            (offset, len)
        })
        .collect())
}

/// The names of the folders the frames of `source` are prepared in, the low ones' and the high
/// ones', if the file is there.
pub fn folders_of(source: &Path) -> Vec<String> {
    [Level::Low, Level::High].into_iter().filter_map(|level| folder_name(source, level).ok()).collect()
}

/// Whether a folder named `name` holds prepared frames: `file-` and 16 hexadecimal digits, and
/// `-high` after them for the high ones.
pub fn is_cache_folder_name(name: &str) -> bool {
    let name = name.strip_suffix(HIGH_SUFFIX).unwrap_or(name);
    name.strip_prefix("file-").is_some_and(|hash| hash.len() == 16 && hash.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The folders of prepared frames in `root`: the ones named so that have their description in
/// them. Nothing else in `root` is one, whatever it is called.
pub fn cache_folders(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(is_cache_folder_name))
        .map(|entry| entry.path())
        .filter(|dir| dir.join(META_FILE).is_file())
        .collect()
}

/// How much the prepared frames in `root` take, in bytes.
pub fn frames_size(root: &Path) -> u64 {
    cache_folders(root).iter().map(|dir| folder_size(dir)).sum()
}

fn folder_size(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    entries
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => folder_size(&entry.path()),
            _ => entry.metadata().map_or(0, |meta| meta.len()),
        })
        .sum()
}

/// What clearing the prepared frames did.
#[derive(Debug, Default, PartialEq)]
pub struct Cleared {
    /// Bytes no longer taken.
    pub freed: u64,
    /// Folders that were in use and stay: the open project's, or ones another program had open.
    pub kept: usize,
}

/// Deletes the prepared frames in `root`, all but the folders named in `keep`, which the open project
/// uses. Nothing else in `root` is touched: only folders of prepared frames are.
pub fn clear_frames(root: &Path, keep: &[String]) -> Cleared {
    let mut cleared = Cleared::default();
    for dir in cache_folders(root) {
        if dir.file_name().and_then(|name| name.to_str()).is_some_and(|name| keep.iter().any(|kept| kept == name)) {
            cleared.kept += 1;
            continue;
        }
        let size = folder_size(&dir);
        match fs::remove_dir_all(&dir) {
            Ok(()) => cleared.freed += size,
            Err(_) => {
                cleared.freed += size.saturating_sub(folder_size(&dir));
                cleared.kept += 1;
            }
        }
    }
    cleared
}

/// The name of the folder of the frames of `level` for a local file: it changes when the file is
/// replaced or modified.
fn folder_name(source: &Path, level: Level) -> Result<String> {
    Ok(format!("{}{}", cache_key(source)?, level.suffix()))
}

/// What names the frames of a local file: it changes when the file is replaced or modified.
fn cache_key(source: &Path) -> Result<String> {
    let path = fs::canonicalize(source).with_context(|| format!("can't open {}", source.display()))?;
    let meta = fs::metadata(&path)?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64);
    // FNV-1a: stable across runs and Rust versions, unlike `DefaultHasher`.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let path_text = path.to_string_lossy();
    let bytes = path_text.bytes().chain(meta.len().to_le_bytes()).chain(modified.to_le_bytes());
    for byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    Ok(format!("file-{hash:016x}"))
}

/// Splits ffmpeg's `image2pipe` MJPEG output (JPEG images back to back) into single images.
struct JpegReader<R>(R);

impl<R: BufRead> JpegReader<R> {
    /// Reads the next image into `out`. Returns false at the end of the stream.
    fn next(&mut self, out: &mut Vec<u8>) -> Result<bool> {
        out.clear();
        if self.0.fill_buf()?.is_empty() {
            return Ok(false);
        }
        if self.byte()? != 0xFF || self.byte()? != 0xD8 {
            bail!("broken frame stream: no JPEG start marker");
        }
        out.extend_from_slice(&[0xFF, 0xD8]);
        let mut next = None;
        loop {
            let marker = match next.take() {
                Some(marker) => marker,
                None => self.marker(out)?,
            };
            match marker {
                // End of image.
                0xD9 => return Ok(true),
                // Markers without a payload.
                0x01 | 0xD0..=0xD7 => {}
                // Start of scan: a header, then entropy-coded data up to the next marker.
                0xDA => {
                    self.segment(out)?;
                    next = Some(self.scan(out)?);
                }
                _ => self.segment(out)?,
            }
        }
    }

    fn byte(&mut self) -> Result<u8> {
        let Some(&byte) = self.0.fill_buf()?.first() else {
            bail!("frame stream ended in the middle of an image");
        };
        self.0.consume(1);
        Ok(byte)
    }

    /// Reads a marker (0xFF, optional fill bytes, the code) and returns its code.
    fn marker(&mut self, out: &mut Vec<u8>) -> Result<u8> {
        if self.byte()? != 0xFF {
            bail!("broken frame stream: expected a JPEG marker");
        }
        let mut code = self.byte()?;
        while code == 0xFF {
            code = self.byte()?;
        }
        out.extend_from_slice(&[0xFF, code]);
        Ok(code)
    }

    /// Reads a segment: a big-endian length that counts itself, then the payload.
    fn segment(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let len_bytes = [self.byte()?, self.byte()?];
        let len = u16::from_be_bytes(len_bytes) as usize;
        if len < 2 {
            bail!("broken frame stream: bad JPEG segment length");
        }
        out.extend_from_slice(&len_bytes);
        let start = out.len();
        out.resize(start + len - 2, 0);
        self.0.read_exact(&mut out[start..])?;
        Ok(())
    }

    /// Reads entropy-coded data up to the next marker and returns that marker's code.
    fn scan(&mut self, out: &mut Vec<u8>) -> Result<u8> {
        loop {
            let buf = self.0.fill_buf()?;
            if buf.is_empty() {
                bail!("frame stream ended in the middle of an image");
            }
            match buf.iter().position(|&b| b == 0xFF) {
                None => {
                    let n = buf.len();
                    out.extend_from_slice(buf);
                    self.0.consume(n);
                }
                Some(i) => {
                    out.extend_from_slice(&buf[..i]);
                    self.0.consume(i + 1);
                    let mut code = self.byte()?;
                    while code == 0xFF {
                        code = self.byte()?;
                    }
                    out.extend_from_slice(&[0xFF, code]);
                    // Stuffed zero bytes and restart markers are part of the data.
                    if code != 0x00 && !(0xD0..=0xD7).contains(&code) {
                        return Ok(code);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn jpeg(seed: u8) -> Vec<u8> {
        let img = image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([x as u8 * 4, y as u8 * 5, seed]));
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(&img).unwrap();
        out
    }

    #[test]
    fn jpeg_reader_splits_back_to_back_images() {
        let (a, b) = (jpeg(1), jpeg(200));
        let mut reader = JpegReader(std::io::Cursor::new([a.clone(), b.clone()].concat()));
        let mut out = Vec::new();
        assert!(reader.next(&mut out).unwrap());
        assert_eq!(out, a);
        assert!(reader.next(&mut out).unwrap());
        assert_eq!(out, b);
        assert!(!reader.next(&mut out).unwrap());
    }

    #[test]
    fn clearing_deletes_prepared_frames_and_nothing_else() {
        let root = std::env::temp_dir().join(format!("dicing_splicing_clear_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let frames = |name: &str, with_meta: bool| {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(FRAMES_FILE), vec![0u8; 1000]).unwrap();
            if with_meta {
                fs::write(dir.join(META_FILE), "{}").unwrap();
            }
            dir
        };
        let old = frames("file-0123456789abcdef", true);
        let old_high = frames("file-0123456789abcdef-high", true);
        let open = frames("file-fedcba9876543210", true);
        let open_high = frames("file-fedcba9876543210-high", true);
        // A folder chosen by mistake, say a whole drive, has other things in it: they stay.
        let lookalike = frames("file-0123456789abcdeg", true);
        let lookalike_high = frames("file-0123456789abcdef-hi", true);
        let without_meta = frames("file-1111111111111111", false);
        let photos = frames("Photos", true);
        fs::write(root.join("file-2222222222222222"), "a file, not a folder").unwrap();

        assert_eq!(cache_folders(&root).len(), 4);
        assert_eq!(frames_size(&root), 4 * 1002);
        let cleared = clear_frames(&root, &["file-fedcba9876543210".to_owned(), "file-fedcba9876543210-high".to_owned()]);
        assert_eq!(cleared, Cleared { freed: 2 * 1002, kept: 2 });
        assert!(!old.exists() && !old_high.exists());
        for kept in [&open, &open_high, &lookalike, &lookalike_high, &without_meta, &photos] {
            assert!(kept.join(FRAMES_FILE).is_file(), "{}", kept.display());
        }
        assert!(root.join("file-2222222222222222").is_file());
        assert!(is_cache_folder_name("file-00000000000000ff") && is_cache_folder_name("file-00000000000000ff-high"));
        assert!(!is_cache_folder_name("file-0") && !is_cache_folder_name("file-0-high") && !is_cache_folder_name("cache"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn jpeg_reader_rejects_a_truncated_image() {
        let a = jpeg(1);
        let mut reader = JpegReader(std::io::Cursor::new(a[..a.len() / 2].to_vec()));
        assert!(reader.next(&mut Vec::new()).is_err());
    }

    #[test]
    fn frame_format_limits_size_and_rate() {
        let info = |w, h, num, den| MediaInfo { duration: 1.0, width: w, height: h, fps: Rational { num, den }, has_audio: false, image: false, alpha: Default::default(), from_start: false };
        let f = FrameFormat::for_source(&info(1920, 1080, 60000, 1001), Level::Low);
        assert_eq!((f.width, f.height, f.fps), (960, 540, Rational { num: 60000, den: 2002 }));
        let f = FrameFormat::for_source(&info(1080, 1920, 25, 1), Level::Low);
        assert_eq!((f.width, f.height, f.fps), (540, 960, Rational { num: 25, den: 1 }));
        let f = FrameFormat::for_source(&info(320, 240, 30, 1), Level::Low);
        assert_eq!((f.width, f.height), (320, 240));

        // The high frames: twice as large at most, as many of them.
        let f = FrameFormat::for_source(&info(3840, 2160, 60000, 1001), Level::High);
        assert_eq!((f.width, f.height, f.fps), (1920, 1080, Rational { num: 60000, den: 2002 }));
        let f = FrameFormat::for_source(&info(1080, 1920, 25, 1), Level::High);
        assert_eq!((f.width, f.height), (1080, 1920));
        let f = FrameFormat::for_source(&info(1280, 720, 30, 1), Level::High);
        assert_eq!((f.width, f.height), (1280, 720));
        // With alpha, the same sizes; it starts under whole squares of a JPEG.
        let clear = MediaInfo { alpha: crate::media::probe::Alpha::Frames, ..info(1920, 1080, 30, 1) };
        let f = FrameFormat::for_source(&clear, Level::Low);
        assert_eq!((f.width, f.height, f.alpha, f.alpha_row()), (960, 540, true, 544));
        assert_eq!(FrameFormat { height: 552, ..f }.alpha_row(), 552);
        // What was written before: no alpha, and an opaque one is written as then.
        let old: FrameFormat = serde_json::from_str(r#"{"fps":{"num":25,"den":1},"width":960,"height":540}"#).unwrap();
        assert!(!old.alpha && !serde_json::to_string(&old).unwrap().contains("alpha"));
        assert!(!high_is_low(&info(1280, 720, 30, 1)));
        assert!(high_is_low(&info(320, 240, 30, 1)) && high_is_low(&info(960, 540, 30, 1)));
    }

    /// The high frames are a cache of their own, beside the low one: the same frames, larger,
    /// without the sound.
    #[test]
    fn the_high_frames_are_a_cache_of_their_own_without_the_sound() {
        if tools::check(tools::FFMPEG).is_err() || tools::check(tools::FFPROBE).is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("dicing_splicing_high_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.mp4");
        #[rustfmt::skip]
        let status = tools::command(tools::FFMPEG)
            .args([
                "-v", "error",
                "-f", "lavfi", "-i", "testsrc=size=1280x720:rate=25:duration=2",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=2",
                "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());
        let (root, notify): (_, Notify) = (dir.join("cache"), Arc::new(|| {}));
        let ready = |cache: &MediaCache| {
            let started = Instant::now();
            while !matches!(cache.status(), CacheStatus::Ready) {
                assert!(!matches!(cache.status(), CacheStatus::Failed(_)), "the build failed");
                assert!(started.elapsed() < Duration::from_secs(60), "the build timed out");
                thread::sleep(Duration::from_millis(20));
            }
        };
        let frame_size = |cache: &MediaCache, n: usize| {
            let (offset, len) = cache.frames.get(n).unwrap();
            let bytes = fs::read(cache.frames_path()).unwrap();
            let frame = image::load_from_memory(&bytes[offset as usize..][..len as usize]).unwrap();
            (frame.width(), frame.height())
        };

        let low = MediaCache::open_in(&root, &source, Level::Low, notify.clone()).unwrap();
        let high = MediaCache::open_in(&root, &source, Level::High, notify.clone()).unwrap();
        ready(&low);
        ready(&high);
        assert_ne!(low.dir, high.dir);
        assert!(high.dir.file_name().unwrap().to_str().unwrap().ends_with("-high"));
        assert_eq!(folders_of(&source), [low.dir.file_name().unwrap().to_str().unwrap(), high.dir.file_name().unwrap().to_str().unwrap()]);
        assert_eq!((low.format.width, low.format.height), (960, 540));
        assert_eq!((high.format.width, high.format.height, high.format.fps), (1280, 720, low.format.fps));
        assert_eq!(high.frame_count(), low.frame_count());
        assert_eq!(frame_size(&high, 10), (1280, 720));
        assert_eq!(frame_size(&low, 10), (960, 540));
        // The sound is the low frames' only.
        assert!(!low.audio.get().unwrap().is_empty());
        assert!(high.audio.get().is_some_and(|pcm| pcm.is_empty()));
        assert!(!high.dir.join(AUDIO_FILE).exists());
        drop((low, high));

        let high = MediaCache::open_in(&root, &source, Level::High, notify).unwrap();
        assert!(high.build.is_none(), "the second open reuses the high frames");
        assert_eq!((high.format.width, high.frame_count()), (1280, 50));
        drop(high);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Builds a cache from a generated clip with the real ffmpeg, then reopens it.
    #[test]
    fn builds_and_reuses_the_cache() {
        if tools::check(tools::FFMPEG).is_err() || tools::check(tools::FFPROBE).is_err() {
            eprintln!("ffmpeg/ffprobe not found, skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("dicing_splicing_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.mp4");
        #[rustfmt::skip]
        let status = tools::command(tools::FFMPEG)
            .args([
                "-v", "error",
                "-f", "lavfi", "-i", "testsrc=size=320x240:rate=25:duration=2",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=2",
                "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());

        let root = dir.join("cache");
        let notify: Notify = Arc::new(|| {});
        let cache = MediaCache::open_in(&root, &source, Level::Low, notify.clone()).unwrap();
        assert!(cache.build.is_some());
        let started = Instant::now();
        loop {
            match cache.status() {
                CacheStatus::Ready => break,
                CacheStatus::Failed(e) => panic!("cache build failed: {e}"),
                CacheStatus::Building(_) => {
                    assert!(started.elapsed() < Duration::from_secs(60), "cache build timed out");
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
        assert_eq!(cache.format, FrameFormat { fps: Rational { num: 25, den: 1 }, width: 320, height: 240, alpha: false });
        assert_eq!(cache.frame_count(), 50);
        let samples = cache.audio.get().unwrap().len() as i64;
        assert!((samples - 2 * 2 * AUDIO_RATE as i64).abs() < 2 * AUDIO_RATE as i64 / 10, "{samples} samples");
        let (offset, len) = cache.frames.get(10).unwrap();
        let bytes = fs::read(cache.frames_path()).unwrap();
        let frame = image::load_from_memory(&bytes[offset as usize..][..len as usize]).unwrap();
        assert_eq!((frame.width(), frame.height()), (320, 240));
        drop(cache);

        let cache = MediaCache::open_in(&root, &source, Level::Low, notify).unwrap();
        assert!(cache.build.is_none(), "the second open must reuse the cache");
        assert_eq!(cache.frame_count(), 50);
        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    /// An image's cache is its one picture, turned as the photo says, and transparent where it is.
    #[test]
    fn an_image_is_one_frame_turned_upright_and_transparent_where_it_is() {
        if tools::check(tools::FFMPEG).is_err() || tools::check(tools::FFPROBE).is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("dicing_splicing_image_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // Half transparent red on the left half, all transparent white on the right.
        let png = dir.join("half.png");
        let picture = "color=c=red@0.5:s=40x20,format=rgba,pad=80:20:0:0:color=white@0";
        let status = tools::command(tools::FFMPEG).args(["-v", "error", "-f", "lavfi", "-i", picture, "-frames:v", "1"]).arg(&png).status().unwrap();
        assert!(status.success());
        // A photo stored lying on its side, with an EXIF orientation that stands it up.
        let lying = dir.join("lying.jpg");
        let status = tools::command(tools::FFMPEG).args(["-v", "error", "-f", "lavfi", "-i", "testsrc=s=64x32", "-frames:v", "1"]).arg(&lying).status().unwrap();
        assert!(status.success());
        let jpeg = fs::read(&lying).unwrap();
        // An APP1 segment right after the start: Exif, a little-endian TIFF header and one entry,
        // the orientation (0x0112), a SHORT of value 6: turn it a quarter clockwise.
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec();
        let mut app1 = vec![0xFF, 0xE1];
        app1.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        app1.append(&mut exif);
        let photo = dir.join("photo.jpg");
        fs::write(&photo, [&jpeg[..2], &app1, &jpeg[2..]].concat()).unwrap();

        let (root, notify): (_, Notify) = (dir.join("cache"), Arc::new(|| {}));
        let ready = |cache: &MediaCache| {
            let started = Instant::now();
            while !matches!(cache.status(), CacheStatus::Ready) {
                assert!(!matches!(cache.status(), CacheStatus::Failed(_)), "the build failed");
                assert!(started.elapsed() < Duration::from_secs(60), "the build timed out");
                thread::sleep(Duration::from_millis(20));
            }
        };
        let frame = |cache: &MediaCache| {
            let (offset, len) = cache.frames.get(0).unwrap();
            let bytes = fs::read(cache.frames_path()).unwrap();
            crate::media::frames::decode(&bytes[offset as usize..][..len as usize], &cache.format).unwrap()
        };
        let cache = MediaCache::open_in(&root, &png, Level::Low, notify.clone()).unwrap();
        assert!(cache.info.image && cache.info.duration == 0.0 && cache.info.transparent());
        ready(&cache);
        assert_eq!(cache.frame_count(), 1);
        let picture = frame(&cache);
        assert_eq!(picture.size, [80, 20], "its alpha is no part of the picture");
        let at = |x: usize, y: usize| picture.pixels[y * 80 + x].to_array();
        let [r, g, b, a] = at(10, 10);
        assert!((120..=136).contains(&r) && g < 12 && b < 12 && (120..=136).contains(&a), "half of red: {r} {g} {b} {a}");
        assert_eq!(at(70, 10), [0, 0, 0, 0], "nothing, whatever colour it has");

        let cache = MediaCache::open_in(&root, &photo, Level::Low, notify).unwrap();
        assert_eq!((cache.info.width, cache.info.height), (32, 64), "stood up");
        assert!(!cache.info.transparent() && !cache.format.alpha);
        ready(&cache);
        assert_eq!(frame(&cache).size, [32, 64]);
        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Frames with alpha, low and high, against what the file really has: the colours as they show,
    /// and how much of them does.
    #[test]
    fn the_frames_of_a_transparent_video_have_its_alpha() {
        if tools::check(tools::FFMPEG).is_err() || tools::check(tools::FFPROBE).is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("dicing_splicing_clear_frames_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // Red that comes in from nothing at the left to all of it at the right, green where nothing
        // of it shows: that green has to stay out. 720 rows are no whole squares of a JPEG at 540.
        let source = dir.join("clear.mov");
        let picture = "color=red:s=1280x720:r=5:d=1,format=rgba,geq=r='if(lt(X,320),0,255)':g='if(lt(X,320),255,0)':b=0:a='clip((X-320)*255/639,0,255)'";
        let status = tools::command(tools::FFMPEG).args(["-v", "error", "-f", "lavfi", "-i", picture, "-c:v", "png"]).arg(&source).status().unwrap();
        assert!(status.success());
        let (root, notify): (_, Notify) = (dir.join("cache"), Arc::new(|| {}));
        for (level, size) in [(Level::Low, [960, 540]), (Level::High, [1280, 720])] {
            let cache = MediaCache::open_in(&root, &source, level, notify.clone()).unwrap();
            let started = Instant::now();
            while !matches!(cache.status(), CacheStatus::Ready) {
                assert!(!matches!(cache.status(), CacheStatus::Failed(_)), "the build failed");
                assert!(started.elapsed() < Duration::from_secs(60), "the build timed out");
                thread::sleep(Duration::from_millis(20));
            }
            assert!(cache.format.alpha && cache.frame_count() == 5);
            let (offset, len) = cache.frames.get(2).unwrap();
            let bytes = fs::read(cache.frames_path()).unwrap();
            let frame = crate::media::frames::decode(&bytes[offset as usize..][..len as usize], &cache.format).unwrap();
            assert_eq!(frame.size, size, "{level:?}");
            let mut worst = 0;
            for y in [0, 5, size[1] / 2, size[1] - 1] {
                for x in (4..size[0] - 4).step_by(7) {
                    let at = (x as f64 + 0.5) * 1280.0 / size[0] as f64 - 0.5;
                    let want = ((at - 320.0) * 255.0 / 639.0).clamp(0.0, 255.0);
                    let [r, g, b, a] = frame.pixels[y * size[0] + x].to_array();
                    worst = worst.max((f64::from(r) - want).abs() as i32).max((f64::from(a) - want).abs() as i32);
                    assert!(g <= 6 && b <= 6, "{level:?} at {x}, {y}: {r} {g} {b} {a}");
                    assert!(r <= a && g <= a && b <= a, "{level:?}: no more colour than shows");
                }
            }
            assert!(worst <= 8, "{level:?}: off by {worst}");
            drop(cache);
            assert!(MediaCache::open_in(&root, &source, level, notify.clone()).unwrap().build.is_none(), "{level:?} is used again");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_of_sound_only_gets_its_sound_and_no_frames() {
        if tools::check(tools::FFMPEG).is_err() || tools::check(tools::FFPROBE).is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("dicing_splicing_sound_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("tone.m4a");
        let status = tools::command(tools::FFMPEG)
            .args(["-v", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-c:a", "aac"])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());
        let (root, notify): (_, Notify) = (dir.join("cache"), Arc::new(|| {}));
        let cache = MediaCache::open_in(&root, &source, Level::Low, notify.clone()).unwrap();
        assert!(!cache.info.has_video());
        let started = Instant::now();
        while !matches!(cache.status(), CacheStatus::Ready) {
            assert!(!matches!(cache.status(), CacheStatus::Failed(_)), "the build failed");
            assert!(started.elapsed() < Duration::from_secs(60), "the build timed out");
            thread::sleep(Duration::from_millis(20));
        }
        let samples = cache.audio.get().unwrap().len() as i64;
        assert!((samples - 2 * 2 * AUDIO_RATE as i64).abs() < 2 * AUDIO_RATE as i64 / 10, "{samples} samples");
        assert_eq!(cache.frames.len(), 0);
        drop(cache);
        let cache = MediaCache::open_in(&root, &source, Level::Low, notify).unwrap();
        assert!(cache.build.is_none(), "the second open reuses it, with no frames to look for");
        drop(cache);
        let _ = fs::remove_dir_all(&dir);
    }
}
