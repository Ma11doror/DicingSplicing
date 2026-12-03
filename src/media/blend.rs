//! How a clip's picture mixes with what is under it: for the preview, a table of what each pair of
//! values gives and the frame put together on the processor; for the file, the same formula as an
//! expression of ffmpeg's `lut2`, with the same rounding, so that what one shows the other writes.
//!
//! Red, green and blue each go on their own. What the blend mode makes of the value under the
//! picture and the picture's own is taken as much as the picture's mask says: where it is, as much
//! as its opacity and its fades leave of it. That is ffmpeg's `maskedmerge`, rounded as it rounds:
//! `under + (mixed - under) * mask`. Normal mixes into the picture's own value, so it is the usual
//! laying of one picture over another.

use crate::core::edit::Blend;
use crate::media::geometry::{Outline, Transform};
use egui::{Color32, ColorImage};
use std::sync::OnceLock;

/// What a value `b` under the picture and `s` of the picture make in `mode`, all from 0 to 1: the
/// formulas of Photoshop and of the W3C's compositing, with the comparisons `expression` makes.
pub fn mix(mode: Blend, b: f64, s: f64) -> f64 {
    match mode {
        Blend::Normal => s,
        Blend::Darken => b.min(s),
        Blend::Multiply => b * s,
        Blend::ColorBurn => {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }
        Blend::Lighten => b.max(s),
        Blend::Screen => b + s - b * s,
        Blend::ColorDodge => {
            if b <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }
        Blend::Add => (b + s).min(1.0),
        Blend::Overlay => {
            if b < 0.5 {
                2.0 * b * s
            } else {
                1.0 - 2.0 * (1.0 - b) * (1.0 - s)
            }
        }
        Blend::SoftLight => {
            let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                b + (2.0 * s - 1.0) * (d - b)
            }
        }
        Blend::HardLight => {
            if s < 0.5 {
                2.0 * b * s
            } else {
                1.0 - 2.0 * (1.0 - b) * (1.0 - s)
            }
        }
        Blend::Difference => (b - s).abs(),
        Blend::Exclusion => b + s - 2.0 * b * s,
    }
}

/// What the values `b` under the picture and `s` of it make in `mode`, kept within 0..255 and
/// rounded.
pub fn value(mode: Blend, b: u8, s: u8) -> u8 {
    (mix(mode, f64::from(b) / 255.0, f64::from(s) / 255.0).clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8
}

/// What every pair of values makes in `mode`: the value under the picture times 256, plus its own.
pub fn table(mode: Blend) -> &'static [u8] {
    static TABLES: [OnceLock<Vec<u8>>; Blend::ALL.len()] = [const { OnceLock::new() }; Blend::ALL.len()];
    let index = Blend::ALL.iter().position(|known| *known == mode).unwrap_or(0);
    TABLES[index].get_or_init(|| (0..=255u8).flat_map(|b| (0..=255u8).map(move |s| value(mode, b, s))).collect())
}

/// How much of `mixed` is taken over `under` by a mask of `mask`, as `maskedmerge` takes it.
pub fn merge(under: u8, mixed: u8, mask: u8) -> u8 {
    let (under, mixed, mask) = (u32::from(under), u32::from(mixed), u32::from(mask));
    ((under * (255 - mask) + mixed * mask + 127) / 255) as u8
}

/// The formula of `mode` for ffmpeg's expressions: `x` is the value under the picture, `y` its own,
/// both from 0 to 255; what it gives, rounded, as `value` gives it. None for Normal, which ffmpeg
/// lays with `overlay`.
fn expression(mode: Blend) -> Option<String> {
    let formula = match mode {
        Blend::Normal => return None,
        Blend::Darken => "min(B,S)",
        Blend::Multiply => "B*S",
        // The edge cases by the values themselves, which are whole numbers there.
        Blend::ColorBurn => "if(gte(x,255),1,if(eq(y,0),0,1-min(1,(1-B)/S)))",
        Blend::Lighten => "max(B,S)",
        Blend::Screen => "B+S-B*S",
        Blend::ColorDodge => "if(eq(x,0),0,if(gte(y,255),1,min(1,B/(1-S))))",
        Blend::Add => "min(1,B+S)",
        Blend::Overlay => "if(lt(B,0.5),2*B*S,1-2*(1-B)*(1-S))",
        Blend::SoftLight => "if(lte(S,0.5),B-(1-2*S)*B*(1-B),B+(2*S-1)*(if(lte(B,0.25),((16*B-12)*B+4)*B,sqrt(B))-B))",
        Blend::HardLight => "if(lt(S,0.5),2*B*S,1-2*(1-B)*(1-S))",
        Blend::Difference => "abs(B-S)",
        Blend::Exclusion => "B+S-2*B*S",
    };
    let formula = formula.replace('B', "(x/255)").replace('S', "(y/255)");
    Some(format!("floor(clip({formula},0,1)*255+0.5)"))
}

/// ffmpeg's filter that mixes the picture of its second input over its first one, both `gbrp`, in
/// `mode`: what is then taken by the mask. None for Normal.
pub fn lut2(mode: Blend) -> Option<String> {
    let formula = expression(mode)?;
    Some(format!("lut2=c0='{formula}':c1='{formula}':c2='{formula}'"))
}

/// A picture `compose` lays on the frame.
pub struct Sheet<'a> {
    /// Its pixels, as much of each as shows: a frame of its source as the preview has it, its colour
    /// done.
    pub image: &'a ColorImage,
    /// How large its source is, which its transform counts in.
    pub source: [f64; 2],
    pub transform: Transform,
    /// How much of it shows, its fades with it, from 0 to 1.
    pub opacity: f64,
    pub blend: Blend,
}

/// Where a sheet's picture is on the composed frame: its source's point at the middle of the first
/// pixel, and how far it goes for a pixel to the right and one down.
struct Mapping {
    origin: [f64; 2],
    across: [f64; 2],
    down: [f64; 2],
    /// Pixels of the composed frame to a pixel of the source.
    reach: f64,
}

impl Mapping {
    fn of(sheet: &Sheet, outline: Outline, pixels: [f64; 2], size: [usize; 2]) -> Self {
        let ([w, h], t) = (sheet.source, &sheet.transform);
        let scale = t.picture_scale(w, h, outline, pixels);
        let per = [pixels[0] / size[0] as f64, pixels[1] / size[1] as f64];
        // From a pixel's middle to an offset from the frame's middle, in the source's pixels.
        let offset = |x: f64, y: f64| [((x + 0.5) * per[0] - pixels[0] / 2.0) / scale, ((y + 0.5) * per[1] - pixels[1] / 2.0) / scale];
        let at = |x: f64, y: f64| t.output_to_source(w, h, offset(x, y));
        let origin = at(0.0, 0.0);
        let (right, below) = (at(1.0, 0.0), at(0.0, 1.0));
        Mapping {
            origin,
            across: [right[0] - origin[0], right[1] - origin[1]],
            down: [below[0] - origin[0], below[1] - origin[1]],
            reach: scale / per[0],
        }
    }
}

/// The pixel of `image` at the point `[u, v]` of it, from 0 to 1 across and down, between the four
/// around it: its colours as much as they show, and how much that is.
fn sample(image: &ColorImage, u: f32, v: f32) -> [f32; 4] {
    let [iw, ih] = image.size;
    let x = (u * iw as f32 - 0.5).clamp(0.0, (iw - 1) as f32);
    let y = (v * ih as f32 - 0.5).clamp(0.0, (ih - 1) as f32);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(iw - 1), (y0 + 1).min(ih - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let at = |x: usize, y: usize| image.pixels[y * iw + x].to_array();
    let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    let mut out = [0.0; 4];
    for (k, value) in out.iter_mut().enumerate() {
        let top = f32::from(a[k]) + (f32::from(b[k]) - f32::from(a[k])) * fx;
        let low = f32::from(c[k]) + (f32::from(d[k]) - f32::from(c[k])) * fx;
        *value = top + (low - top) * fy;
    }
    out
}

/// Lays `sheet` on the rows of the frame from `first_row` on, `width` pixels each.
fn lay(rows: &mut [Color32], first_row: usize, width: usize, sheet: &Sheet, map: &Mapping) {
    let [w, h] = sheet.source;
    // What the crop leaves is all there is of the picture.
    let [x0, y0, x1, y1] = sheet.transform.kept(w, h);
    let bars = sheet.transform.bars;
    let opacity = sheet.opacity.clamp(0.0, 1.0) as f32;
    let table = (!sheet.blend.is_normal()).then(|| table(sheet.blend));
    for (r, row) in rows.chunks_exact_mut(width).enumerate() {
        let y = (first_row + r) as f64;
        let start = [map.origin[0] + map.down[0] * y, map.origin[1] + map.down[1] * y];
        for (x, pixel) in row.iter_mut().enumerate() {
            let [sx, sy] = [start[0] + map.across[0] * x as f64, start[1] + map.across[1] * x as f64];
            // How much of the pixel the picture covers, by how far it is inside its edges.
            let edge = (sx - x0).min(x1 - sx).min(sy - y0).min(y1 - sy) * map.reach;
            let cover = (edge + 0.5).clamp(0.0, 1.0) as f32;
            let own = if cover > 0.0 { sample(sheet.image, (sx / w) as f32, (sy / h) as f32) } else { [0.0; 4] };
            // How much of the pixel shows: what its edges leave of it, and its own alpha.
            let shows = if own[3] >= 255.0 { cover } else { cover * own[3] / 255.0 };
            // Bars: black around the picture and behind it, all of the frame as much as the opacity says.
            let mask = if bars { opacity } else { shows * opacity };
            let mask = (mask * 255.0 + 0.5) as u8;
            if mask == 0 {
                continue;
            }
            let under = pixel.to_array();
            let mut out = [0u8; 3];
            for k in 0..3 {
                // As much of it as shows, laid on black, as the bars have it; else the colour itself.
                let s = match (bars, own[3] >= 255.0) {
                    (true, _) => own[k] * cover,
                    (false, true) => own[k],
                    (false, false) => (own[k] * 255.0 / own[3]).min(255.0),
                };
                let s = (s + 0.5) as u8;
                let mixed = table.map_or(s, |table| table[usize::from(under[k]) << 8 | usize::from(s)]);
                out[k] = merge(under[k], mixed, mask);
            }
            *pixel = Color32::from_rgb(out[0], out[1], out[2]);
        }
    }
}

/// The frame of a result of `pixels`, `size` pixels large: `sheets` laid on black one after another,
/// the lowest first, each where its transform puts it, mixed with what is under it by its blend mode,
/// as much of it as its opacity says. A few rows at a time on each of the processor's threads.
pub fn compose(sheets: &[Sheet], outline: Outline, pixels: [f64; 2], size: [usize; 2]) -> ColorImage {
    let [width, height] = size;
    let mut image = ColorImage::new(size, Color32::BLACK);
    if width == 0 || height == 0 {
        return image;
    }
    let maps: Vec<Mapping> = sheets.iter().map(|sheet| Mapping::of(sheet, outline, pixels, size)).collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
    let rows = height.div_ceil(threads);
    std::thread::scope(|scope| {
        for (n, part) in image.pixels.chunks_mut(rows * width).enumerate() {
            let maps = &maps;
            scope.spawn(move || {
                for (sheet, map) in sheets.iter().zip(maps) {
                    lay(part, n * rows, width, sheet, map);
                }
            });
        }
    });
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tools;
    use crate::media::geometry::Mask;

    #[test]
    fn each_mode_does_what_it_says() {
        let near = |mode, b, s, want: f64| (mix(mode, b, s) - want).abs() < 1e-12;
        for b in [0.0, 0.2, 0.5, 0.8, 1.0] {
            assert!(near(Blend::Normal, b, 0.3, 0.3));
            assert!(near(Blend::Multiply, b, 1.0, b), "white leaves it");
            assert!(near(Blend::Multiply, b, 0.0, 0.0), "black makes it black");
            assert!(near(Blend::Screen, b, 0.0, b), "black leaves it");
            assert!(near(Blend::Screen, b, 1.0, 1.0), "white makes it white");
            assert!(near(Blend::Add, b, 0.0, b));
            assert!(near(Blend::Difference, b, b, 0.0), "the same is black");
            assert!(near(Blend::Difference, b, 0.0, b));
            assert!(near(Blend::Overlay, b, 0.5, b), "mid gray leaves it");
            assert!(near(Blend::SoftLight, b, 0.5, b));
            assert!(near(Blend::HardLight, b, 0.5, b));
            assert!(near(Blend::ColorDodge, b, 0.0, b));
            assert!(near(Blend::ColorBurn, b, 1.0, b));
        }
        assert_eq!((mix(Blend::Darken, 0.3, 0.6), mix(Blend::Lighten, 0.3, 0.6)), (0.3, 0.6));
        assert!(mix(Blend::Overlay, 0.2, 0.9) < mix(Blend::HardLight, 0.2, 0.9), "Overlay goes by what is under, Hard light by the picture");
        assert_eq!((value(Blend::Multiply, 200, 128), value(Blend::Screen, 0, 77)), (100, 77));
        assert_eq!(table(Blend::Multiply)[200 << 8 | 128], 100);
        assert_eq!((merge(100, 200, 0), merge(100, 200, 255), merge(100, 200, 128)), (100, 200, 150));
        assert_eq!(lut2(Blend::Normal), None);
    }

    /// Runs `graph` on a picture of 256 × `rows` pixels of red, green and blue values, given; what
    /// comes out, 256 × 256.
    fn ffmpeg(input: &[u8], rows: usize, graph: &str) -> Vec<u8> {
        let mut child = tools::command(tools::FFMPEG)
            .args(["-v", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("256x{rows}"), "-i", "pipe:0"])
            .args(["-filter_complex", graph, "-map", "[o]", "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let feed = input.to_vec();
        let writer = std::thread::spawn(move || std::io::Write::write_all(&mut stdin, &feed));
        let output = child.wait_with_output().unwrap();
        writer.join().unwrap().unwrap();
        assert!(output.status.success(), "{graph}\n{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(output.stdout.len(), 256 * 256 * 3);
        output.stdout
    }

    /// The preview's table and merge against ffmpeg's `lut2` and `maskedmerge`, on every pair of
    /// values in every mode, with masks of every value.
    #[test]
    fn ffmpeg_mixes_as_the_preview_does() {
        if tools::check(tools::FFMPEG).is_err() {
            return;
        }
        // Three bands of 256 × 256: what is under, rising to the right; the picture, rising down;
        // the mask, every value somewhere.
        let mask = |x: usize, y: usize| ((x * 7 + y * 13) % 256) as u8;
        let mut input = Vec::new();
        for band in 0..3 {
            for y in 0..256 {
                for x in 0..256 {
                    let v = match band {
                        0 => x as u8,
                        1 => y as u8,
                        _ => mask(x, y),
                    };
                    input.extend([v; 3]);
                }
            }
        }
        for mode in Blend::ALL.into_iter().filter(|mode| !mode.is_normal()) {
            let lut = lut2(mode).unwrap();
            // First what the mode makes, then what the mask takes of it.
            let graph = format!("[0]split[a][b];[a]crop=256:256:0:0,format=gbrp[x];[b]crop=256:256:0:256,format=gbrp[y];[x][y]{lut},format=rgb24[o]");
            let mixed = ffmpeg(&input, 768, &graph);
            let graph = format!(
                "[0]split=3[a][b][c];[a]crop=256:256:0:0,format=gbrp,split[x1][x2];[b]crop=256:256:0:256,format=gbrp[y];\
                 [c]crop=256:256:0:512,format=gbrp[m];[x1][y]{lut}[mixed];[x2][mixed][m]maskedmerge,format=rgb24[o]"
            );
            let merged = ffmpeg(&input, 768, &graph);
            let table = table(mode);
            for y in 0..256 {
                for x in 0..256 {
                    let i = (y * 256 + x) * 3;
                    let want = table[x << 8 | y];
                    assert_eq!(mixed[i], want, "{mode:?}: under {x}, picture {y}");
                    assert_eq!(merged[i], merge(x as u8, want, mask(x, y)), "{mode:?}: under {x}, picture {y}, mask {}", mask(x, y));
                }
            }
        }
    }

    fn picture(size: [usize; 2], color: impl Fn(usize, usize) -> [u8; 3]) -> ColorImage {
        let pixels = (0..size[0] * size[1]).map(|i| {
            let [r, g, b] = color(i % size[0], i / size[0]);
            Color32::from_rgb(r, g, b)
        });
        ColorImage { size, pixels: pixels.collect() }
    }

    #[test]
    fn the_frame_is_put_together_from_its_pictures() {
        let outline = Outline { aspect: 16.0 / 9.0, mask: Mask::Rect };
        let (pixels, size) = ([1920.0, 1080.0], [64, 36]);
        let base = picture([64, 36], |x, _| [x as u8 * 4, 100, 200]);
        let gray = picture([16, 9], |_, _| [128, 128, 128]);
        let sheet = |image, transform, opacity, blend| Sheet { image, source: [1920.0, 1080.0], transform, opacity, blend };
        let full = Transform::default();
        let at = |frame: &ColorImage, x: usize, y: usize| frame.pixels[y * frame.size[0] + x].to_array();

        // Nothing: black. A picture on all of it: itself.
        assert_eq!(at(&compose(&[], outline, pixels, size), 5, 5), [0, 0, 0, 255]);
        let frame = compose(&[sheet(&base, full, 1.0, Blend::Normal)], outline, pixels, size);
        assert_eq!((at(&frame, 0, 0), at(&frame, 63, 35)), ([0, 100, 200, 255], [252, 100, 200, 255]));
        // Half of it over black.
        let frame = compose(&[sheet(&base, full, 0.5, Blend::Normal)], outline, pixels, size);
        assert_eq!(at(&frame, 10, 10), [20, 50, 100, 255]);
        // Mid gray multiplied in: half as bright; over black in Screen: itself.
        let frame = compose(&[sheet(&base, full, 1.0, Blend::Normal), sheet(&gray, full, 1.0, Blend::Multiply)], outline, pixels, size);
        assert_eq!(at(&frame, 10, 10), [20, 50, 100, 255]);
        let frame = compose(&[sheet(&gray, full, 1.0, Blend::Screen)], outline, pixels, size);
        assert_eq!(at(&frame, 10, 10), [128, 128, 128, 255]);
        // A quarter of the frame in its top left corner: the rest shows what is under it.
        let corner = Transform { zoom: 0.25, cx: 0.5 + 1.5, cy: 0.5 + 1.5, ..full };
        let frame = compose(&[sheet(&base, full, 1.0, Blend::Normal), sheet(&gray, corner, 1.0, Blend::Normal)], outline, pixels, size);
        assert_eq!((at(&frame, 2, 2), at(&frame, 15, 8), at(&frame, 16, 9)), ([128, 128, 128, 255], [128, 128, 128, 255], [64, 100, 200, 255]));
        // With bars, black around it, over all of what is under.
        let frame = compose(&[sheet(&base, full, 1.0, Blend::Normal), sheet(&gray, Transform { bars: true, ..corner }, 1.0, Blend::Normal)], outline, pixels, size);
        assert_eq!((at(&frame, 2, 2), at(&frame, 40, 20)), ([128, 128, 128, 255], [0, 0, 0, 255]));
        // Its edge in the middle of a pixel: half of it there, and half of what is under it or of the bars.
        let between = Transform { cx: corner.cx - 0.5 / 64.0 * 4.0, ..corner };
        let frame = compose(&[sheet(&base, full, 1.0, Blend::Normal), sheet(&gray, between, 1.0, Blend::Normal)], outline, pixels, size);
        assert_eq!((at(&frame, 15, 5), at(&frame, 16, 5), at(&frame, 17, 5)), ([128, 128, 128, 255], [96, 114, 164, 255], [68, 100, 200, 255]));
        let frame = compose(&[sheet(&base, full, 1.0, Blend::Normal), sheet(&gray, Transform { bars: true, ..between }, 1.0, Blend::Normal)], outline, pixels, size);
        assert_eq!((at(&frame, 15, 5), at(&frame, 16, 5), at(&frame, 17, 5)), ([128, 128, 128, 255], [64, 64, 64, 255], [0, 0, 0, 255]));
    }
}
