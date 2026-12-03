//! What a view of the editor shows: a frame of whichever source it needs, decoded from the frames
//! prepared for the editor: the high ones where they are wanted and that frame is ready, else the
//! low ones. Each source gets a decoder of its own for each when it is first needed, so that going
//! back and forth between clips of two sources does not start anything anew.

use crate::core::edit::{Color, SourceId};
use crate::media::cache::{FrameIndex, Level, MediaCache};
use crate::media::color::Grade;
use crate::media::frames::FrameDecoder;
use crate::media::{timecode, Notify};
use egui::{ColorImage, TextureFilter, TextureHandle, TextureOptions};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// How the frames are drawn: smooth when larger than they are, and from smaller copies of
/// themselves when smaller, so that a large frame shown small does not shimmer.
pub const FRAME_TEXTURE: TextureOptions = TextureOptions { mipmap_mode: Some(TextureFilter::Linear), ..TextureOptions::LINEAR };

/// The frames of a source there are to show: the low ones, and the high ones when they are wanted,
/// as far as they are ready.
#[derive(Clone, Copy)]
pub struct Prepared<'a> {
    pub low: &'a MediaCache,
    pub high: Option<&'a MediaCache>,
}

pub struct Picture {
    name: &'static str,
    notify: Notify,
    /// With the frames file each one reads: a file put in another's place has new frames.
    decoders: BTreeMap<(SourceId, Level), (PathBuf, FrameDecoder)>,
    texture: Option<TextureHandle>,
    /// The texture's pixels, for a frame put together on the processor.
    image: Option<Arc<ColorImage>>,
    /// The source whose frame the texture holds.
    shown: Option<SourceId>,
    /// The frame asked for last, and which of its frames.
    wanted: Option<(SourceId, usize, Level)>,
    /// The last frame as it was decoded, for its colour to change without decoding it again.
    raw: Option<ColorImage>,
    /// The colour frames are shown in, and the one the texture has.
    color: Option<Color>,
    shown_color: Option<Color>,
}

impl Picture {
    pub fn new(name: &'static str, notify: Notify) -> Self {
        Self { name, notify, decoders: BTreeMap::new(), texture: None, image: None, shown: None, wanted: None, raw: None, color: None, shown_color: None }
    }

    /// The colour of the clip the frames are of; None shows them as they are.
    pub fn set_color(&mut self, color: Option<Color>) {
        self.color = color;
    }

    /// Asks for the frame of `source` at source time `t`. Returns the frame's number.
    pub fn want(&mut self, source: SourceId, t: f64, prepared: Prepared) -> usize {
        let frame = frame_at(prepared.low, t);
        let (cache, level) = match prepared.high.filter(|high| level_of(Some(&*high.frames), frame) == Level::High) {
            Some(high) => (high, Level::High),
            None => (prepared.low, Level::Low),
        };
        if self.wanted == Some((source, frame, level)) {
            return frame;
        }
        let path = cache.frames_path();
        let key = (source, level);
        if self.decoders.get(&key).is_none_or(|(known, _)| *known != path) {
            let decoder = FrameDecoder::new(path.clone(), cache.frames.clone(), cache.format, self.notify.clone());
            self.decoders.insert(key, (path, decoder));
        }
        if let Some((_, decoder)) = self.decoders.get(&key) {
            decoder.request(frame);
        }
        self.wanted = Some((source, frame, level));
        frame
    }

    /// Takes in what the decoders have decoded, in the colour asked for. Frames of a source no longer
    /// wanted are dropped, and so are the other frames of the one wanted once it has one to show: low
    /// frames once high ones are wanted, high ones once low ones are. A new colour redraws the frame
    /// there is.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let mut fresh = false;
        for (&(source, level), (_, decoder)) in &self.decoders {
            let Some(image) = decoder.poll() else { continue };
            let Some((wanted, _, wanted_level)) = self.wanted else { continue };
            if wanted != source || (level != wanted_level && self.shown == Some(source)) {
                continue;
            }
            self.raw = Some(image);
            self.shown = Some(source);
            fresh = true;
        }
        if !fresh && self.color == self.shown_color {
            return;
        }
        let Some(raw) = &self.raw else { return };
        let mut image = raw.clone();
        if let Some(color) = &self.color {
            Grade::new(color).apply(&mut image.pixels);
        }
        let image = Arc::new(image);
        match &mut self.texture {
            Some(texture) => texture.set(Arc::clone(&image), FRAME_TEXTURE),
            None => self.texture = Some(ctx.load_texture(self.name, Arc::clone(&image), FRAME_TEXTURE)),
        }
        self.image = Some(image);
        self.shown_color = self.color;
    }

    /// The texture, if it holds a frame of `source`.
    pub fn of(&self, source: SourceId) -> Option<&TextureHandle> {
        self.texture.as_ref().filter(|_| self.shown == Some(source))
    }

    /// The texture's pixels, if it holds a frame of `source`.
    pub fn image_of(&self, source: SourceId) -> Option<&Arc<ColorImage>> {
        self.image.as_ref().filter(|_| self.shown == Some(source))
    }

    /// Forgets a source, whose frames are gone or are being made again.
    pub fn forget(&mut self, source: SourceId) {
        self.decoders.retain(|(of, _), _| *of != source);
        if self.shown == Some(source) {
            self.shown = None;
            self.raw = None;
            self.image = None;
        }
        if self.wanted.is_some_and(|(wanted, ..)| wanted == source) {
            self.wanted = None;
        }
    }
}

/// The prepared frame at source time `t`.
pub fn frame_at(cache: &MediaCache, t: f64) -> usize {
    let last = cache.frame_count() as i64 - 1;
    timecode::frame_index(t, cache.format.fps.as_f64()).clamp(0, last.max(0)) as usize
}

/// Which frames frame number `frame` is shown from: the high ones, of `high`, once they have it.
fn level_of(high: Option<&FrameIndex>, frame: usize) -> Level {
    match high {
        Some(index) if index.get(frame).is_some() => Level::High,
        _ => Level::Low,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_comes_from_the_high_frames_once_they_have_it() {
        assert_eq!(level_of(None, 0), Level::Low);
        // Prepared up to frame 9: the frames after it come from the low ones until then.
        let high = FrameIndex::with_frames(10);
        assert_eq!(level_of(Some(&high), 0), Level::High);
        assert_eq!(level_of(Some(&high), 9), Level::High);
        assert_eq!(level_of(Some(&high), 10), Level::Low);
        assert_eq!(level_of(Some(&FrameIndex::default()), 0), Level::Low);
    }
}
