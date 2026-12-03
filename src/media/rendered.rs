//! The result's frames as the export draws them, for the preview: ffmpeg makes them with the
//! export's own graph, from the sources at the output's size and frame rate, and hands them over
//! through a pipe one after another, as plain pixels. Nothing goes to the disk. Only a few are held
//! at a time: ffmpeg waits while they are not taken.

use crate::core::edit::Sequence;
use crate::core::tools;
use crate::media::render;
use crate::media::{Notify, SourceFiles};
use anyhow::{Context, Result};
use egui::ColorImage;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;

/// How many drawn frames wait to be taken before ffmpeg waits too.
const WAITING: usize = 2;
/// The last lines ffmpeg said about an error.
const ERROR_LINES: usize = 4;

/// A frame of the result: its number from the first one drawn, and its pixels.
pub struct Frame {
    pub index: usize,
    pub image: Arc<ColorImage>,
}

/// What ffmpeg's drawing comes to, for the one that takes the frames.
#[derive(Default)]
struct Shared {
    cancelled: AtomicBool,
    child: Mutex<Option<Child>>,
    /// Why it stopped before its last frame, when it did.
    failed: Mutex<Option<String>>,
}

impl Shared {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        if let Ok(mut child) = self.child.lock() {
            if let Some(child) = child.as_mut() {
                tools::kill_tree(child);
            }
        }
    }
}

/// Frames of the edit from a moment on, being drawn. Dropping it stops the drawing.
pub struct RenderedFrames {
    /// Where the first frame is, in timeline seconds; how many frames there are a second, and how
    /// many there are to be.
    pub from: f64,
    pub rate: f64,
    pub count: usize,
    /// The frames' size in pixels.
    pub size: [usize; 2],
    frames: Receiver<Frame>,
    /// All its frames have been taken, or as many as there will be.
    done: bool,
    shared: Arc<Shared>,
}

impl RenderedFrames {
    /// Starts drawing `count` frames of the edit from timeline `from` on.
    pub fn start(files: &SourceFiles, sequence: &Sequence, from: f64, count: usize, notify: Notify) -> Result<Self> {
        let (plan, size, rate) = render::preview_plan(files, sequence, from, count)?;
        let mut child = tools::command(tools::FFMPEG)
            .args(&plan.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("Can't start ffmpeg")?;
        let stdout = child.stdout.take().context("ffmpeg has no output")?;
        let stderr = child.stderr.take().context("ffmpeg has no error output")?;
        let shared = Arc::new(Shared::default());
        *shared.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        let (sender, frames) = mpsc::sync_channel(WAITING);
        {
            let shared = shared.clone();
            thread::spawn(move || {
                // The plan goes when ffmpeg is done: its graph may be in a file it reads.
                let _plan = plan;
                let errors = thread::spawn(move || {
                    let mut last = VecDeque::new();
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        if last.len() == ERROR_LINES {
                            last.pop_front();
                        }
                        last.push_back(line);
                    }
                    last.into_iter().collect::<Vec<_>>().join("\n")
                });
                let taken = hand_over(stdout, size, &sender, &shared, &notify);
                let status = shared.child.lock().ok().and_then(|mut child| child.take()).map(|mut child| child.wait());
                let errors = errors.join().unwrap_or_default();
                if !shared.cancelled.load(Ordering::Relaxed) {
                    let failed = match (taken, status) {
                        (Ok(n), Some(Ok(status))) if status.success() && n == count => None,
                        (Err(e), _) => Some(format!("{e:#}")),
                        _ if errors.is_empty() => Some("ffmpeg stopped before the frame was drawn".to_owned()),
                        _ => Some(errors),
                    };
                    if let Ok(mut slot) = shared.failed.lock() {
                        *slot = failed;
                    }
                }
                // The frames' end shows when the sender goes, after the failure is known.
                drop(sender);
                notify();
            });
        }
        Ok(Self { from, rate, count, size, frames, done: false, shared })
    }

    /// Frames handed over by hand, for tests: `feed` gives them, and dropping it ends them.
    #[cfg(test)]
    pub fn fed(from: f64, rate: f64, count: usize, size: [usize; 2]) -> (Self, SyncSender<Frame>) {
        let (feed, frames) = mpsc::sync_channel(count.max(1));
        (Self { from, rate, count, size, frames, done: false, shared: Arc::default() }, feed)
    }

    /// The next frame, if it has been drawn.
    pub fn next(&mut self) -> Option<Frame> {
        match self.frames.try_recv() {
            Ok(frame) => Some(frame),
            Err(TryRecvError::Disconnected) => {
                self.done = true;
                None
            }
            Err(TryRecvError::Empty) => None,
        }
    }

    /// All its frames have been taken, or as many as there will be: `failed` says why not all.
    pub fn done(&self) -> bool {
        self.done
    }

    /// Why the drawing stopped before its last frame, if it did.
    pub fn failed(&self) -> Option<String> {
        self.shared.failed.lock().ok()?.clone()
    }

    /// Where frame number `index` is, in timeline seconds.
    pub fn time_of(&self, index: usize) -> f64 {
        self.from + index as f64 / self.rate
    }

    /// Where the frames end, in timeline seconds.
    pub fn end(&self) -> f64 {
        self.time_of(self.count)
    }
}

impl Drop for RenderedFrames {
    fn drop(&mut self) {
        // ffmpeg is stopped; the thread that took its frames ends with it, or once it finds that
        // nobody takes them.
        self.shared.cancel();
    }
}

/// Takes ffmpeg's frames from `out` and hands them over, until it ends or nobody takes them. Returns
/// how many there were.
fn hand_over(out: impl Read, [w, h]: [usize; 2], sender: &SyncSender<Frame>, shared: &Shared, notify: &Notify) -> Result<usize> {
    let mut out = BufReader::with_capacity(1 << 20, out);
    let mut bytes = vec![0u8; w * h * 3];
    let mut index = 0;
    while !shared.cancelled.load(Ordering::Relaxed) && read_whole(&mut out, &mut bytes)? {
        let image = Arc::new(ColorImage::from_rgb([w, h], &bytes));
        if sender.send(Frame { index, image }).is_err() {
            break;
        }
        index += 1;
        notify();
    }
    Ok(index)
}

/// Fills `buffer` from `out`. False when `out` has ended before any of it; an error when it ends
/// in the middle.
fn read_whole(out: &mut impl Read, buffer: &mut [u8]) -> Result<bool> {
    let mut filled = 0;
    while filled < buffer.len() {
        match out.read(&mut buffer[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => anyhow::bail!("ffmpeg stopped in the middle of a frame"),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::edit::Clip;
    use crate::media::probe;
    use crate::media::SourceFile;
    use std::fs;
    use std::time::{Duration, Instant};

    fn have_ffmpeg() -> bool {
        tools::check(tools::FFMPEG).is_ok() && tools::check(tools::FFPROBE).is_ok()
    }

    /// A clip of `seconds` and the files to draw it from.
    fn source(name: &str, seconds: u32) -> (std::path::PathBuf, SourceFiles, Sequence) {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_rendered_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("source.mp4");
        let picture = format!("testsrc2=size=320x240:rate=25:duration={seconds}");
        let status = tools::command(tools::FFMPEG)
            .args(["-v", "error", "-f", "lavfi", "-i", &picture, "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let info = probe::probe(&path).unwrap();
        let files = SourceFiles::from([(0, SourceFile { path, info })]);
        let mut sequence = Sequence::new(Clip::new("source".into(), f64::from(seconds)));
        sequence.settings.frame_rate = crate::core::export::FrameRate::Fixed(25.0);
        (dir, files, sequence)
    }

    fn take_all(frames: &mut RenderedFrames) -> Vec<Frame> {
        let started = Instant::now();
        let mut taken = Vec::new();
        while !frames.done() {
            match frames.next() {
                Some(frame) => taken.push(frame),
                None => thread::sleep(Duration::from_millis(2)),
            }
            assert!(started.elapsed() < Duration::from_secs(60), "the frames do not end");
        }
        taken
    }

    #[test]
    fn frames_come_one_after_another_and_end() {
        if !have_ffmpeg() {
            return;
        }
        let (dir, files, sequence) = source("all", 2);
        let mut frames = RenderedFrames::start(&files, &sequence, 0.4, 6, Arc::new(|| {})).unwrap();
        assert_eq!((frames.rate, frames.count), (25.0, 6));
        assert!((frames.end() - (0.4 + 6.0 / 25.0)).abs() < 1e-9);
        let taken = take_all(&mut frames);
        assert_eq!(taken.iter().map(|frame| frame.index).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
        assert_eq!(taken[0].image.size, frames.size);
        assert_eq!(frames.failed(), None);
        // Each frame its own moment of the moving picture.
        assert_ne!(taken[0].image.pixels, taken[1].image.pixels);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ffmpeg_waits_for_its_frames_to_be_taken_and_stops_when_dropped() {
        if !have_ffmpeg() {
            return;
        }
        let (dir, files, sequence) = source("dropped", 4);
        let mut frames = RenderedFrames::start(&files, &sequence, 0.0, 100, Arc::new(|| {})).unwrap();
        let started = Instant::now();
        while frames.next().is_none() {
            assert!(started.elapsed() < Duration::from_secs(30), "no first frame");
            thread::sleep(Duration::from_millis(2));
        }
        // Not taken: ffmpeg holds on, and has not drawn them all.
        thread::sleep(Duration::from_millis(300));
        let child = frames.shared.child.lock().unwrap().as_mut().map(|child| child.try_wait().map(|status| status.is_none()));
        assert!(matches!(child, Some(Ok(true))), "ffmpeg should still be waiting: {child:?}");
        let shared = frames.shared.clone();
        drop(frames);
        let started = Instant::now();
        while shared.child.lock().unwrap().is_some() {
            assert!(started.elapsed() < Duration::from_secs(10), "ffmpeg was not stopped");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(shared.failed.lock().unwrap().clone(), None, "a cancelled drawing has not failed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_frame_that_cant_be_drawn_says_why() {
        if !have_ffmpeg() {
            return;
        }
        let (dir, mut files, sequence) = source("gone", 1);
        let gone = dir.join("gone.mp4");
        files.get_mut(&0).unwrap().path = gone;
        let mut frames = RenderedFrames::start(&files, &sequence, 0.0, 1, Arc::new(|| {})).unwrap();
        assert!(take_all(&mut frames).is_empty());
        assert!(frames.failed().is_some_and(|why| !why.is_empty()));
        let _ = fs::remove_dir_all(&dir);
    }
}
