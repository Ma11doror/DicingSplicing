//! Decodes cached frames on a worker thread. Only the latest request matters: while scrubbing,
//! frames the UI has already moved past are skipped instead of queued.

use crate::media::cache::{FrameFormat, FrameIndex};
use crate::media::Notify;
use egui::{Color32, ColorImage};
use image::ImageFormat;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub struct FrameDecoder {
    shared: Arc<Shared>,
    results: Receiver<ColorImage>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Request {
    frame: Option<usize>,
    shutdown: bool,
}

#[derive(Default)]
struct Shared {
    request: Mutex<Request>,
    wake: Condvar,
}

/// The picture of the prepared frame in `jpeg`, as egui has it: of a source with transparent parts,
/// the colours as much as they show, and how much that is. None for what is no such frame.
pub fn decode(jpeg: &[u8], format: &FrameFormat) -> Option<ColorImage> {
    let rgb = image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg).ok()?.into_rgb8();
    let size = [rgb.width() as usize, rgb.height() as usize];
    if !format.alpha {
        return Some(ColorImage::from_rgb(size, rgb.as_raw()));
    }
    let [w, h, alpha_row] = [format.width, format.height, format.alpha_row()].map(|side| side as usize);
    if size != [w, alpha_row + h] {
        return None;
    }
    let (colors, alphas) = rgb.as_raw().split_at(w * alpha_row * 3);
    let pixels = colors.chunks_exact(3).take(w * h).zip(alphas.chunks_exact(3)).map(|(color, alpha)| {
        let alpha = settled(alpha[0]);
        // The JPEG blurs a little of both over their edges: no more colour than shows.
        Color32::from_rgba_premultiplied(color[0].min(alpha), color[1].min(alpha), color[2].min(alpha), alpha)
    });
    Some(ColorImage { size: [w, h], pixels: pixels.collect() })
}

/// An alpha as it was before a JPEG blurred it a little: next to nothing is nothing, and next to all
/// of it all.
fn settled(alpha: u8) -> u8 {
    match alpha {
        0..=4 => 0,
        251..=255 => 255,
        alpha => alpha,
    }
}

impl FrameDecoder {
    /// Decodes the frames of `format` in the file `path`.
    pub fn new(path: PathBuf, index: Arc<FrameIndex>, format: FrameFormat, notify: Notify) -> Self {
        let shared = Arc::new(Shared::default());
        let (sender, results) = mpsc::channel();
        let worker = {
            let shared = shared.clone();
            thread::spawn(move || decode_loop(&path, &index, &format, &shared, &sender, &notify))
        };
        Self { shared, results, worker: Some(worker) }
    }

    /// Asks for a frame, replacing any request that has not been picked up yet.
    pub fn request(&self, frame: usize) {
        self.shared.request.lock().unwrap().frame = Some(frame);
        self.shared.wake.notify_one();
    }

    /// The newest decoded frame since the last call, if any.
    pub fn poll(&self) -> Option<ColorImage> {
        self.results.try_iter().last()
    }
}

impl Drop for FrameDecoder {
    fn drop(&mut self) {
        self.shared.request.lock().unwrap().shutdown = true;
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn decode_loop(path: &Path, index: &FrameIndex, format: &FrameFormat, shared: &Shared, results: &Sender<ColorImage>, notify: &Notify) {
    let mut file: Option<File> = None;
    let mut jpeg = Vec::new();
    loop {
        let (offset, len) = {
            let mut request = shared.request.lock().unwrap();
            loop {
                if request.shutdown {
                    return;
                }
                match request.frame {
                    Some(frame) => match index.get(frame) {
                        Some((offset, len)) => {
                            request.frame = None;
                            break (offset, len);
                        }
                        // Not cached yet: keep it requested and look again shortly.
                        None => request = shared.wake.wait_timeout(request, Duration::from_millis(100)).unwrap().0,
                    },
                    None => request = shared.wake.wait(request).unwrap(),
                }
            }
        };

        if file.is_none() {
            file = File::open(path).ok();
        }
        let Some(f) = file.as_mut() else { continue };
        jpeg.resize(len as usize, 0);
        if f.seek(SeekFrom::Start(offset)).and_then(|_| f.read_exact(&mut jpeg)).is_err() {
            file = None;
            continue;
        }
        let Some(image) = decode(&jpeg, format) else { continue };
        if results.send(image).is_err() {
            return;
        }
        notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alpha_blurred_a_little_is_as_it_was() {
        assert_eq!([0, 1, 4, 5, 128, 250, 251, 254, 255].map(settled), [0, 0, 0, 5, 128, 250, 255, 255, 255]);
    }
}
