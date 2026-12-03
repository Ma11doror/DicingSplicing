//! What the preview shows at Preview Quality Output: the result's frames as the export draws them,
//! from the sources at the output's size. On pause, the frame at the playhead, drawn once the edit
//! and the playhead have stayed as they are for a moment. While playing, the frames from the
//! playhead on, drawn ahead in pieces. Where they can't be drawn as fast as they play, every one of
//! them still shows, later: playback goes slower than real time, without its sound, and says so.

use crate::core::edit::Sequence;
use crate::media::rendered::{Frame, RenderedFrames};
use crate::media::{render, Notify, SourceFiles};
use crate::ui::picture::FRAME_TEXTURE;
use crate::ui::viewer::OutputView;
use anyhow::Result;
use egui::{ColorImage, TextureHandle};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

/// How long the edit and the playhead stay as they are before their frame is drawn.
const SETTLE_SECONDS: f64 = 0.2;
/// How far ahead of the playhead frames are drawn and kept, and how much memory they take at most.
const AHEAD_SECONDS: f64 = 0.5;
const AHEAD_BYTES: usize = 256 << 20;
/// Playback starts once this much is drawn ahead, or this long after its first frame showed.
const START_SECONDS: f64 = 0.25;
const START_WAIT_SECONDS: f64 = 1.0;
/// Frames are drawn in pieces this long: ffmpeg opens the files of a piece as it starts, so a long
/// edit does not have all of its files opened before its first frame.
const PIECE_SECONDS: f64 = 10.0;
/// The next piece starts being drawn this long before the one playing ends.
const PIECE_LEAD_SECONDS: f64 = 2.0;
/// How fast playback goes is measured over this long.
const SPEED_WINDOW_SECONDS: f64 = 1.0;

/// The edit a frame is of: the frame stays the same while these do.
#[derive(Clone, PartialEq)]
pub struct Edit {
    sequence: Sequence,
    files: SourceFiles,
}

impl Edit {
    fn of(sequence: &Sequence, files: &SourceFiles) -> Self {
        Self { sequence: sequence.clone(), files: files.clone() }
    }

    fn is(&self, sequence: &Sequence, files: &SourceFiles) -> bool {
        self.sequence == *sequence && self.files == *files
    }
}

/// What playback goes through: from where to where, and round again or not.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub start: f64,
    pub end: f64,
    pub looping: bool,
}

/// What the sound is to do after a step of playback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sound {
    Keep,
    /// From where the playhead is.
    Start,
    Stop,
}

/// A step of playback: where the playhead is, what the sound does, and whether playback is over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub position: f64,
    pub sound: Sound,
    pub ended: bool,
}

impl Step {
    fn at(position: f64, sound: Sound) -> Self {
        Self { position, sound, ended: false }
    }

    fn end(position: f64) -> Self {
        Self { position, sound: Sound::Keep, ended: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// The frames are being drawn from the playhead on, and the sound waits. Since when the first
    /// of them shows.
    Starting { first_at: Option<f64> },
    /// Real time: the sound is the clock, and each frame shows at its time.
    RealTime,
    /// Behind real time: each frame shows as soon as it is there, a frame's time after the one
    /// before it at the soonest, and the sound is off. When the last one showed.
    Slow { shown_at: f64 },
    /// The edit is being changed: the pictures show as they are, in real time with the sound, and
    /// the frames are drawn again from where the playhead is once the edit has stayed so a moment.
    Live { changed_at: f64 },
    /// The frames could not be drawn: the pictures show as they are, in real time with the sound.
    Failed,
}

/// What starts the drawing of `count` frames of an edit from a moment on: ffmpeg, or the frames a
/// test hands over.
type Starter = Box<dyn FnMut(&Edit, f64, usize, &Notify) -> Result<RenderedFrames>>;

fn start_drawing(edit: &Edit, from: f64, count: usize, notify: &Notify) -> Result<RenderedFrames> {
    RenderedFrames::start(&edit.files, &edit.sequence, from, count, notify.clone())
}

struct Playback {
    edit: Edit,
    rate: f64,
    bounds: Bounds,
    /// The pieces being drawn: the one playing first, then the next one once this one nears its end.
    pieces: VecDeque<RenderedFrames>,
    /// Frames of the piece playing, taken in and not shown yet, in order.
    ahead: VecDeque<Frame>,
    /// How many frames `ahead` holds at most: half a second's, as memory allows.
    room: usize,
    /// The number of the frame of the piece playing that shows, once one of it has.
    last: Option<usize>,
    phase: Phase,
    position: f64,
    /// A frame of this edit shows: the texture's.
    showing: bool,
    /// When frames showed lately: how fast it goes.
    shown_at: VecDeque<f64>,
    /// Why the frames could not be drawn.
    failed: Option<String>,
}

impl Playback {
    /// Draws the frames again from `at` on; the sound waits for them.
    fn restart(&mut self, at: f64, start: &mut Starter, notify: &Notify) {
        self.pieces.clear();
        self.ahead.clear();
        self.last = None;
        self.position = at;
        self.phase = Phase::Starting { first_at: None };
        self.start_piece(at, start, notify);
    }

    /// Starts drawing the piece from `from` on: as long as a piece is, or up to the end.
    fn start_piece(&mut self, from: f64, start: &mut Starter, notify: &Notify) {
        let left = ((self.bounds.end - from) * self.rate).round();
        let count = (PIECE_SECONDS * self.rate).round().min(left).max(0.0) as usize;
        if count == 0 {
            return;
        }
        match start(&self.edit, from, count, notify) {
            Ok(piece) => {
                let bytes = (piece.size[0] * piece.size[1] * 4).max(1);
                self.room = ((AHEAD_SECONDS * self.rate).round() as usize).min(AHEAD_BYTES / bytes).max(2);
                self.pieces.push_back(piece);
            }
            Err(error) => self.failed = Some(format!("{error:#}")),
        }
    }

    /// Where the piece after the one playing starts: where that one ends, or back at the start.
    fn next_from(&self) -> Option<f64> {
        let end = self.pieces.front()?.end();
        if end < self.bounds.end - 0.5 / self.rate {
            Some(end)
        } else {
            self.bounds.looping.then_some(self.bounds.start)
        }
    }

    /// Starts drawing the next piece while the one playing nears its end.
    fn lead(&mut self, start: &mut Starter, notify: &Notify) {
        let near = self.pieces.front().is_some_and(|piece| piece.end() - self.position < PIECE_LEAD_SECONDS);
        if self.pieces.len() == 1 && near {
            if let Some(from) = self.next_from() {
                self.start_piece(from, start, notify);
            }
        }
    }

    /// Takes in the frames of the piece playing, as many as there is room for.
    fn take_in(&mut self) {
        let Some(piece) = self.pieces.front_mut() else { return };
        while self.ahead.len() < self.room {
            match piece.next() {
                Some(frame) => self.ahead.push_back(frame),
                None => break,
            }
        }
        if piece.done() {
            if let Some(why) = piece.failed() {
                self.failed = Some(why);
            }
        }
    }

    /// The piece playing has nothing more to show.
    fn piece_over(&self) -> bool {
        self.ahead.is_empty() && self.pieces.front().is_none_or(RenderedFrames::done)
    }

    /// Goes on to the next piece; false when there is none.
    fn next_piece(&mut self) -> bool {
        self.pieces.pop_front();
        self.ahead.clear();
        self.last = None;
        !self.pieces.is_empty()
    }

    /// Where the frame `index` of the piece playing is.
    fn time_of(&self, index: usize) -> f64 {
        self.pieces.front().map_or(self.position, |piece| piece.time_of(index))
    }

    /// A frame of the piece playing shows now.
    fn showed(&mut self, frame: &Frame, now: f64) {
        self.position = self.time_of(frame.index);
        self.last = Some(frame.index);
        self.showing = true;
        self.shown_at.push_back(now);
        while self.shown_at.front().is_some_and(|&at| now - at > SPEED_WINDOW_SECONDS) {
            self.shown_at.pop_front();
        }
    }

    /// The sound runs while this goes on.
    fn sound_runs(&self) -> bool {
        matches!(self.phase, Phase::RealTime | Phase::Live { .. } | Phase::Failed)
    }
}

/// The frames Output shows, and what it says about them.
pub struct OutputPreview {
    notify: Notify,
    start: Starter,
    texture: Option<TextureHandle>,
    /// On pause: what the texture shows, the frame of this edit at this moment.
    shown: Option<(Edit, f64)>,
    /// On pause: the frame being drawn, of this edit at this moment.
    drawing: Option<(Edit, f64, RenderedFrames)>,
    /// On pause: what was asked for last, and since when. It is drawn once it has stayed a moment.
    asked: Option<(Edit, f64, f64)>,
    /// On pause: the frame that could not be drawn, and why.
    failed: Option<(Edit, f64, String)>,
    playback: Option<Playback>,
    /// What is said over the preview.
    notice: Option<String>,
}

impl OutputPreview {
    pub fn new(notify: Notify) -> Self {
        Self::with_starter(notify, Box::new(start_drawing))
    }

    fn with_starter(notify: Notify, start: Starter) -> Self {
        Self { notify, start, texture: None, shown: None, drawing: None, asked: None, failed: None, playback: None, notice: None }
    }

    /// Lets go of all of it: the preview shows something else now.
    pub fn clear(&mut self) {
        let start = std::mem::replace(&mut self.start, Box::new(start_drawing));
        *self = Self::with_starter(self.notify.clone(), start);
    }

    fn show(&mut self, ctx: &egui::Context, image: Arc<ColorImage>) {
        match &mut self.texture {
            Some(texture) => texture.set(image, FRAME_TEXTURE),
            None => self.texture = Some(ctx.load_texture("output frame as exported", image, FRAME_TEXTURE)),
        }
    }

    /// On pause: the frame of the edit at `time`, drawn once they have stayed so a moment.
    pub fn still(&mut self, ctx: &egui::Context, sequence: &Sequence, files: &SourceFiles, time: f64, now: f64) {
        self.playback = None;
        self.notice = None;
        let here = |edit: &Edit, at: f64| at == time && edit.is(sequence, files);
        if self.shown.as_ref().is_some_and(|(edit, at)| here(edit, *at)) {
            self.drawing = None;
            self.asked = None;
            return;
        }
        if let Some((_, _, why)) = self.failed.as_ref().filter(|(edit, at, _)| here(edit, *at)) {
            self.notice = Some(format!("Output can't draw this frame: {why}"));
            return;
        }
        if self.drawing.as_ref().is_some_and(|(edit, at, _)| here(edit, *at)) {
            let Some((_, _, frames)) = self.drawing.as_mut() else { return };
            let (frame, done, why) = (frames.next(), frames.done(), frames.failed());
            if let Some(frame) = frame {
                let Some((edit, at, _)) = self.drawing.take() else { return };
                self.show(ctx, frame.image);
                self.shown = Some((edit, at));
            } else if done {
                let Some((edit, at, _)) = self.drawing.take() else { return };
                self.failed = Some((edit, at, why.unwrap_or_else(|| "ffmpeg drew no frame".to_owned())));
            }
            return;
        }
        match &self.asked {
            Some((edit, at, since)) if here(edit, *at) => {
                let waited = now - since;
                if waited < SETTLE_SECONDS {
                    ctx.request_repaint_after(Duration::from_secs_f64(SETTLE_SECONDS - waited));
                    return;
                }
                let Some((edit, at, _)) = self.asked.take() else { return };
                match (self.start)(&edit, at, 1, &self.notify) {
                    Ok(frames) => self.drawing = Some((edit, at, frames)),
                    Err(error) => self.failed = Some((edit, at, format!("{error:#}"))),
                }
            }
            _ => {
                self.drawing = None;
                self.asked = Some((Edit::of(sequence, files), time, now));
                ctx.request_repaint_after(Duration::from_secs_f64(SETTLE_SECONDS));
            }
        }
    }

    /// Playback starts at `from`: the frames are drawn from there on, and the sound waits for them.
    pub fn play(&mut self, sequence: &Sequence, files: &SourceFiles, from: f64, bounds: Bounds) {
        let showing = self.shown.as_ref().is_some_and(|(edit, at)| *at == from && edit.is(sequence, files));
        self.drawing = None;
        self.asked = None;
        self.failed = None;
        self.notice = None;
        let rate = render::output_fps(sequence, files);
        let mut playback = Playback {
            edit: Edit::of(sequence, files),
            rate,
            bounds,
            pieces: VecDeque::new(),
            ahead: VecDeque::new(),
            room: 2,
            last: None,
            phase: Phase::Starting { first_at: None },
            position: from,
            showing,
            shown_at: VecDeque::new(),
            failed: None,
        };
        playback.restart(from, &mut self.start, &self.notify);
        self.playback = Some(playback);
    }

    /// Playback stopped at `position`: the frame that shows stays, as the frame there.
    pub fn stop(&mut self, position: f64) {
        if let Some(playback) = self.playback.take() {
            if playback.showing {
                self.shown = Some((playback.edit, position));
            }
        }
        self.notice = None;
    }

    /// The sound runs now: its position is the clock.
    pub fn sound_runs(&self) -> bool {
        self.playback.as_ref().is_some_and(Playback::sound_runs)
    }

    /// Playback shows Output's frames, not the pictures: they need not be decoded.
    pub fn shows_its_frames(&self) -> bool {
        self.playback.as_ref().is_some_and(|playback| playback.showing && matches!(playback.phase, Phase::RealTime | Phase::Slow { .. }))
    }

    /// A step of playback. `sound` is where the sound is and whether it plays, while it runs.
    pub fn step(&mut self, ctx: &egui::Context, sequence: &Sequence, files: &SourceFiles, bounds: Bounds, sound: Option<(f64, bool)>, now: f64) -> Step {
        let Some(mut playback) = self.playback.take() else { return Step::end(sound.map_or(0.0, |(t, _)| t)) };
        let step = self.step_with(&mut playback, ctx, sequence, files, bounds, sound, now);
        self.notice = notice(&playback);
        self.playback = Some(playback);
        step
    }

    #[allow(clippy::too_many_arguments)]
    fn step_with(&mut self, playback: &mut Playback, ctx: &egui::Context, sequence: &Sequence, files: &SourceFiles, bounds: Bounds, sound: Option<(f64, bool)>, now: f64) -> Step {
        let settle = Duration::from_secs_f64(SETTLE_SECONDS);
        playback.bounds = bounds;
        let runs = playback.sound_runs();
        let clock = |playback: &Playback| sound.filter(|_| runs).unwrap_or((playback.position, true));
        // Changed: the pictures as they are, in real time, until the change has stayed a moment.
        if !playback.edit.is(sequence, files) {
            let (t, _) = clock(playback);
            playback.edit = Edit::of(sequence, files);
            playback.pieces.clear();
            playback.ahead.clear();
            playback.showing = false;
            playback.failed = None;
            playback.position = t;
            playback.phase = Phase::Live { changed_at: now };
            ctx.request_repaint_after(settle);
            return Step::at(t, if runs { Sound::Keep } else { Sound::Start });
        }
        if playback.failed.is_some() && playback.phase != Phase::Failed {
            let (t, _) = clock(playback);
            playback.phase = Phase::Failed;
            playback.showing = false;
            playback.pieces.clear();
            playback.ahead.clear();
            playback.position = t;
            return Step::at(t, if runs { Sound::Keep } else { Sound::Start });
        }
        match playback.phase {
            Phase::Failed => {
                let (t, playing) = clock(playback);
                playback.position = t;
                if playing { Step::at(t, Sound::Keep) } else { Step::end(t) }
            }
            Phase::Live { changed_at } => {
                let (t, playing) = clock(playback);
                playback.position = t;
                if !playing {
                    return Step::end(t);
                }
                if now - changed_at < SETTLE_SECONDS {
                    ctx.request_repaint_after(settle);
                    return Step::at(t, Sound::Keep);
                }
                playback.restart(t, &mut self.start, &self.notify);
                Step::at(t, Sound::Stop)
            }
            Phase::Starting { first_at } => {
                if playback.pieces.is_empty() {
                    // Nothing left to draw from here: at the end, or round from the start.
                    let (start, position) = (playback.bounds.start, playback.position);
                    if playback.bounds.looping && position > start {
                        playback.restart(start, &mut self.start, &self.notify);
                        return Step::at(start, Sound::Keep);
                    }
                    return Step::end(position);
                }
                playback.take_in();
                let first_at = match first_at {
                    Some(at) => at,
                    None => {
                        let Some(frame) = playback.ahead.pop_front() else {
                            return Step::at(playback.position, Sound::Keep);
                        };
                        self.show(ctx, Arc::clone(&frame.image));
                        playback.showed(&frame, now);
                        playback.phase = Phase::Starting { first_at: Some(now) };
                        now
                    }
                };
                let wanted = ((START_SECONDS * playback.rate).round() as usize).clamp(1, playback.room);
                let ready = playback.ahead.len() >= wanted || playback.pieces.front().is_some_and(RenderedFrames::done) || now - first_at >= START_WAIT_SECONDS;
                if !ready {
                    return Step::at(playback.position, Sound::Keep);
                }
                playback.phase = Phase::RealTime;
                Step::at(playback.position, Sound::Start)
            }
            Phase::RealTime => {
                let (t, playing) = clock(playback);
                if !playing {
                    return Step::end(t);
                }
                // At the very end of a range that goes round: at its start, as the sound is next.
                let t = if playback.bounds.looping && t >= playback.bounds.end { playback.bounds.start } else { t };
                let shown = playback.last.map(|last| playback.time_of(last));
                playback.position = t;
                // Where the sound is: in the piece playing, in the next one (it went on, or round),
                // or elsewhere, and the frames are drawn from there.
                let inside = |piece: &RenderedFrames| t >= piece.from - 0.5 / piece.rate && t < piece.end();
                if !playback.pieces.front().is_some_and(inside) {
                    if playback.pieces.get(1).is_some_and(inside) {
                        playback.next_piece();
                    } else {
                        playback.restart(t, &mut self.start, &self.notify);
                        return Step::at(t, Sound::Stop);
                    }
                }
                playback.lead(&mut self.start, &self.notify);
                playback.take_in();
                let Some(piece) = playback.pieces.front() else { return Step::at(t, Sound::Keep) };
                let wanted = (((t - piece.from) * piece.rate + 1e-6).floor().max(0.0) as usize).min(piece.count.saturating_sub(1));
                let mut latest = None;
                while playback.ahead.front().is_some_and(|frame| frame.index <= wanted) {
                    latest = playback.ahead.pop_front();
                }
                let shown = match latest {
                    Some(frame) => {
                        self.show(ctx, Arc::clone(&frame.image));
                        playback.showed(&frame, now);
                        Some(playback.position)
                    }
                    None => shown,
                };
                playback.position = t;
                // Late by more than a frame: every frame still shows, slower, without the sound.
                let late = playback.last.is_none_or(|last| wanted > last + 1);
                if late && !playback.piece_over() {
                    playback.position = shown.unwrap_or_else(|| piece_start(playback));
                    playback.phase = Phase::Slow { shown_at: now };
                    playback.shown_at.clear();
                    return Step::at(playback.position, Sound::Stop);
                }
                Step::at(t, Sound::Keep)
            }
            Phase::Slow { shown_at } => {
                playback.lead(&mut self.start, &self.notify);
                playback.take_in();
                // Drawn half a second ahead again: real time, with the sound.
                if playback.ahead.len() >= playback.room {
                    playback.phase = Phase::RealTime;
                    return Step::at(playback.position, Sound::Start);
                }
                if now - shown_at < 1.0 / playback.rate {
                    return Step::at(playback.position, Sound::Keep);
                }
                if let Some(frame) = playback.ahead.pop_front() {
                    self.show(ctx, Arc::clone(&frame.image));
                    playback.showed(&frame, now);
                    playback.phase = Phase::Slow { shown_at: now };
                } else if playback.piece_over() {
                    if !playback.next_piece() {
                        return Step::end(playback.position);
                    }
                    playback.take_in();
                }
                Step::at(playback.position, Sound::Keep)
            }
        }
    }

    /// What the preview shows of Output now, on pause at `time` or playing.
    pub fn view(&self, sequence: &Sequence, files: &SourceFiles, time: f64) -> OutputView<'_> {
        let (frame, rendering) = match &self.playback {
            Some(playback) => (self.texture.as_ref().filter(|_| playback.showing), matches!(playback.phase, Phase::Starting { .. })),
            None => {
                let here = self.shown.as_ref().is_some_and(|(edit, at)| *at == time && edit.is(sequence, files));
                (self.texture.as_ref().filter(|_| here), !here && self.notice.is_none())
            }
        };
        OutputView { frame, rendering, notice: self.notice.as_deref() }
    }
}

/// Where the piece playing starts, before any of its frames showed.
fn piece_start(playback: &Playback) -> f64 {
    playback.pieces.front().map_or(playback.position, |piece| piece.from)
}

/// What is said over the preview about playback: that it goes slower than real time and how fast,
/// or why there are no frames.
fn notice(playback: &Playback) -> Option<String> {
    if let Some(why) = &playback.failed {
        return Some(format!("Output can't draw the frames: {why}. The preview shows the pictures as they are"));
    }
    if !matches!(playback.phase, Phase::Slow { .. }) {
        return None;
    }
    let [w, h] = playback.pieces.front().map_or([0, 0], |piece| piece.size);
    let rate = number(playback.rate);
    let measured = playback.shown_at.len() >= 2 && playback.shown_at.back().zip(playback.shown_at.front()).is_some_and(|(last, first)| last - first > 0.25);
    let speed = if measured {
        let fps = playback.shown_at.len() as f64 / SPEED_WINDOW_SECONDS;
        format!("playing at {} frames a second ({:.1}×)", number(fps), fps / playback.rate)
    } else {
        "playing slower than real time".to_owned()
    };
    Some(format!("Output can't keep up with {w}×{h} at {rate} fps: {speed}, without sound. Low and High play in real time"))
}

/// A number of frames a second as people write it: 30, 29.97.
fn number(fps: f64) -> String {
    if (fps - fps.round()).abs() < 0.01 {
        format!("{:.0}", fps.round())
    } else {
        format!("{fps:.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::edit::Clip;
    use crate::core::export::FrameRate;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::mpsc::SyncSender;

    const RATE: f64 = 25.0;
    const SIZE: [usize; 2] = [4, 4];

    /// The pieces asked for: where each starts, how many frames, and what hands its frames over.
    type Asked = Rc<RefCell<Vec<(f64, usize, SyncSender<Frame>)>>>;

    fn preview() -> (OutputPreview, Asked) {
        let asked: Asked = Rc::default();
        let kept = asked.clone();
        let start: Starter = Box::new(move |_, from, count, _| {
            let (frames, feed) = RenderedFrames::fed(from, RATE, count, SIZE);
            kept.borrow_mut().push((from, count, feed));
            Ok(frames)
        });
        (OutputPreview::with_starter(Arc::new(|| {}), start), asked)
    }

    fn edit() -> (Sequence, SourceFiles) {
        let mut sequence = Sequence::new(Clip::new("clip".into(), 20.0));
        sequence.settings.frame_rate = FrameRate::Fixed(RATE);
        (sequence, SourceFiles::new())
    }

    fn frame(index: usize) -> Frame {
        Frame { index, image: Arc::new(ColorImage::new(SIZE, egui::Color32::from_gray(index as u8))) }
    }

    /// Hands over frames `range` of piece `piece`.
    fn feed(asked: &Asked, piece: usize, range: std::ops::Range<usize>) {
        for index in range {
            asked.borrow()[piece].2.send(frame(index)).unwrap();
        }
    }

    const BOUNDS: Bounds = Bounds { start: 0.0, end: 20.0, looping: false };

    #[test]
    fn a_still_frame_is_drawn_once_the_moment_has_stayed() {
        let ctx = egui::Context::default();
        let (mut preview, asked) = preview();
        let (mut sequence, files) = edit();
        preview.still(&ctx, &sequence, &files, 1.0, 0.0);
        preview.still(&ctx, &sequence, &files, 1.0, 0.1);
        assert!(asked.borrow().is_empty(), "drawn before the moment stayed");
        assert!(preview.view(&sequence, &files, 1.0).rendering);
        // The playhead moved: it waits again.
        preview.still(&ctx, &sequence, &files, 1.5, 0.15);
        preview.still(&ctx, &sequence, &files, 1.5, 0.3);
        assert!(asked.borrow().is_empty());
        preview.still(&ctx, &sequence, &files, 1.5, 0.4);
        assert_eq!(asked.borrow().iter().map(|(from, count, _)| (*from, *count)).collect::<Vec<_>>(), [(1.5, 1)]);
        assert!(preview.view(&sequence, &files, 1.5).frame.is_none());
        feed(&asked, 0, 0..1);
        preview.still(&ctx, &sequence, &files, 1.5, 0.45);
        let view = preview.view(&sequence, &files, 1.5);
        assert!(view.frame.is_some() && !view.rendering);
        // Shown only while it is the frame of the edit as it is, at that moment.
        assert!(preview.view(&sequence, &files, 1.6).frame.is_none());
        sequence.clip_mut(crate::core::edit::ClipId { track: 0, index: 0 }).opacity = 0.5;
        assert!(preview.view(&sequence, &files, 1.5).frame.is_none());
    }

    #[test]
    fn a_drawing_that_is_no_longer_wanted_is_dropped() {
        let ctx = egui::Context::default();
        let (mut preview, asked) = preview();
        let (sequence, files) = edit();
        preview.still(&ctx, &sequence, &files, 1.0, 0.0);
        preview.still(&ctx, &sequence, &files, 1.0, 0.3);
        assert_eq!(asked.borrow().len(), 1);
        preview.still(&ctx, &sequence, &files, 2.0, 0.35);
        // The first drawing is let go: its frames go nowhere.
        assert!(asked.borrow()[0].2.send(frame(0)).is_err());
        preview.still(&ctx, &sequence, &files, 2.0, 0.6);
        assert_eq!(asked.borrow().len(), 2);
    }

    /// Plays until `until`, the sound going in real time from where it starts; frames are handed
    /// over by `feed` as each step comes. Returns the steps.
    fn run(preview: &mut OutputPreview, sequence: &Sequence, files: &SourceFiles, from_now: f64, until: f64, mut feed: impl FnMut(f64)) -> Vec<(f64, Step, Option<usize>)> {
        let ctx = egui::Context::default();
        let mut steps = Vec::new();
        let mut sound: Option<(f64, f64)> = None;
        let mut now = from_now;
        while now < until {
            feed(now);
            let position = sound.map(|(started, at)| (at + now - started, true));
            let step = preview.step(&ctx, sequence, files, BOUNDS, position.filter(|_| preview.sound_runs()), now);
            match step.sound {
                Sound::Start => sound = Some((now, step.position)),
                Sound::Stop => sound = None,
                Sound::Keep => {}
            }
            steps.push((now, step, preview.playback.as_ref().and_then(|playback| playback.last)));
            now += 1.0 / 60.0;
        }
        steps
    }

    #[test]
    fn frames_drawn_fast_enough_play_in_real_time_with_the_sound() {
        let (mut preview, asked) = preview();
        let (sequence, files) = edit();
        preview.play(&sequence, &files, 2.0, BOUNDS);
        assert_eq!(asked.borrow()[0].0, 2.0);
        assert_eq!(asked.borrow()[0].1, 250, "a piece of ten seconds");
        // Drawn far ahead from the start.
        feed(&asked, 0, 0..100);
        let steps = run(&mut preview, &sequence, &files, 0.0, 2.0, |_| {});
        assert_eq!(steps[0].1.sound, Sound::Start, "the sound starts once the frames are there");
        assert!(steps.iter().skip(1).all(|(_, step, _)| step.sound == Sound::Keep), "never slower");
        let (now, step, last) = *steps.last().unwrap();
        assert!((step.position - (2.0 + now)).abs() < 0.03, "real time: {} at {now}", step.position);
        assert_eq!(last, Some(((step.position - 2.0) * RATE + 1e-6).floor() as usize), "the frame of that moment");
        assert_eq!(preview.notice, None);
    }

    #[test]
    fn frames_drawn_too_slowly_all_show_later_without_the_sound_and_it_says_so() {
        let (mut preview, asked) = preview();
        let (sequence, files) = edit();
        preview.play(&sequence, &files, 0.0, BOUNDS);
        // Ten frames a second, where it plays twenty-five.
        let mut fed = 0;
        let steps = run(&mut preview, &sequence, &files, 0.0, 3.0, |now| {
            let due = (now * 10.0) as usize + 1;
            if fed < due {
                feed(&asked, 0, fed..due);
                fed = due;
            }
        });
        let sounds: Vec<Sound> = steps.iter().map(|(_, step, _)| step.sound).filter(|sound| *sound != Sound::Keep).collect();
        assert_eq!(sounds, [Sound::Start, Sound::Stop], "the sound starts, then stops for good");
        // Every frame shows, in order: none is left out.
        let mut shown: Vec<usize> = steps.iter().filter_map(|(_, _, last)| *last).collect();
        shown.dedup();
        assert_eq!(shown, (0..shown.len()).collect::<Vec<_>>());
        assert!(shown.len() >= 25, "{} frames in three seconds", shown.len());
        let (_, step, _) = *steps.last().unwrap();
        assert!(step.position < 1.3 && step.position > 0.9, "about ten frames a second: at {}", step.position);
        let notice = preview.notice.clone().unwrap();
        assert!(notice.starts_with("Output can't keep up with 4×4 at 25 fps: playing at 1") && notice.contains("(0.4×), without sound"), "{notice}");
    }

    #[test]
    fn once_the_drawing_is_ahead_again_it_plays_in_real_time() {
        let (mut preview, asked) = preview();
        let (sequence, files) = edit();
        preview.play(&sequence, &files, 0.0, BOUNDS);
        feed(&asked, 0, 0..2);
        // Slow for a second, then all of it at once.
        let mut fed = 2;
        let steps = run(&mut preview, &sequence, &files, 0.0, 4.0, |now| {
            if now > 2.0 && fed == 2 {
                feed(&asked, 0, 2..200);
                fed = 200;
            }
        });
        let sounds: Vec<Sound> = steps.iter().map(|(_, step, _)| step.sound).filter(|sound| *sound != Sound::Keep).collect();
        assert_eq!(sounds, [Sound::Start, Sound::Stop, Sound::Start]);
        assert_eq!(preview.notice, None, "nothing to say in real time");
        assert!(preview.playback.as_ref().is_some_and(|playback| playback.phase == Phase::RealTime));
    }

    #[test]
    fn a_change_while_playing_shows_the_pictures_then_draws_again_from_there() {
        let (mut preview, asked) = preview();
        let (mut sequence, files) = edit();
        preview.play(&sequence, &files, 0.0, BOUNDS);
        feed(&asked, 0, 0..100);
        let ctx = egui::Context::default();
        let first = preview.step(&ctx, &sequence, &files, BOUNDS, None, 0.0);
        assert_eq!(first.sound, Sound::Start);
        let step = preview.step(&ctx, &sequence, &files, BOUNDS, Some((0.5, true)), 0.5);
        assert_eq!(step.sound, Sound::Keep);
        assert!(preview.view(&sequence, &files, 0.5).frame.is_some());

        sequence.clip_mut(crate::core::edit::ClipId { track: 0, index: 0 }).opacity = 0.5;
        let step = preview.step(&ctx, &sequence, &files, BOUNDS, Some((0.6, true)), 0.6);
        assert_eq!((step.position, step.sound), (0.6, Sound::Keep), "the sound goes on");
        assert!(preview.view(&sequence, &files, 0.6).frame.is_none(), "the pictures as they are");
        assert!(!preview.shows_its_frames());
        let step = preview.step(&ctx, &sequence, &files, BOUNDS, Some((0.7, true)), 0.7);
        assert_eq!(step.sound, Sound::Keep);
        assert_eq!(asked.borrow().len(), 1, "not drawn again before the change stays");
        let step = preview.step(&ctx, &sequence, &files, BOUNDS, Some((0.85, true)), 0.85);
        assert_eq!(step.sound, Sound::Stop, "the sound waits for the new frames");
        assert_eq!(asked.borrow().len(), 2);
        assert!((asked.borrow()[1].0 - 0.85).abs() < 1e-9, "drawn from where it is");
    }

    #[test]
    fn the_next_piece_is_drawn_before_the_one_playing_ends_and_playback_goes_round() {
        let (mut preview, asked) = preview();
        let (sequence, files) = edit();
        let bounds = Bounds { start: 1.0, end: 4.0, looping: true };
        preview.play(&sequence, &files, 3.0, bounds);
        assert_eq!((asked.borrow()[0].0, asked.borrow()[0].1), (3.0, 25), "up to the end");
        feed(&asked, 0, 0..25);
        let ctx = egui::Context::default();
        assert_eq!(preview.step(&ctx, &sequence, &files, bounds, None, 0.0).sound, Sound::Start);
        preview.step(&ctx, &sequence, &files, bounds, Some((3.1, true)), 0.1);
        // Less than the lead before its end: the next one, round from the start.
        assert_eq!(asked.borrow().len(), 2);
        assert_eq!((asked.borrow()[1].0, asked.borrow()[1].1), (1.0, 75));
        feed(&asked, 1, 0..20);
        // The sound at the very end, about to go round: the next round's first frame, at once.
        let step = preview.step(&ctx, &sequence, &files, bounds, Some((4.0, true)), 1.0);
        assert_eq!((step.position, step.sound), (1.0, Sound::Keep));
        assert_eq!(asked.borrow().len(), 2, "not drawn again");
        assert_eq!(preview.playback.as_ref().and_then(|playback| playback.last), Some(0));
        // The sound went round: so do the frames, without stopping.
        let step = preview.step(&ctx, &sequence, &files, bounds, Some((1.2, true)), 1.2);
        assert_eq!(step.sound, Sound::Keep);
        assert_eq!(preview.playback.as_ref().and_then(|playback| playback.last), Some(5));
        assert!((step.position - 1.2).abs() < 1e-9);
    }

    #[test]
    fn stopping_keeps_the_frame_as_the_still_one() {
        let (mut preview, asked) = preview();
        let (sequence, files) = edit();
        preview.play(&sequence, &files, 0.0, BOUNDS);
        feed(&asked, 0, 0..30);
        let ctx = egui::Context::default();
        preview.step(&ctx, &sequence, &files, BOUNDS, None, 0.0);
        preview.step(&ctx, &sequence, &files, BOUNDS, Some((0.5, true)), 0.5);
        preview.stop(0.5);
        preview.still(&ctx, &sequence, &files, 0.5, 0.6);
        assert!(preview.view(&sequence, &files, 0.5).frame.is_some());
        preview.still(&ctx, &sequence, &files, 0.5, 2.0);
        assert_eq!(asked.borrow().len(), 1, "not drawn again");
    }
}
