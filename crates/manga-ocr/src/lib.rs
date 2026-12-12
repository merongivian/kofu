//! Reads the text in manga pages on the device, as mokuro does: a text
//! detector (comic-text-detector) finds the speech bubbles and captions, and
//! manga-ocr reads each one. Both are ONNX models the user downloads (see
//! `MODEL_FILES`); the app ships none.

use std::path::Path;

use anyhow::{bail, Context, Result};
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use ort::session::Session;
use ort::value::Tensor;

/// The files a models folder holds.
pub const DETECTOR_FILE: &str = "comic-text-detector.onnx";
pub const ENCODER_FILE: &str = "encoder_model.onnx";
pub const DECODER_FILE: &str = "decoder_model_int8.onnx";
pub const VOCAB_FILE: &str = "vocab.txt";
pub const MODEL_FILES: &[&str] = &[DETECTOR_FILE, ENCODER_FILE, DECODER_FILE, VOCAB_FILE];

/// Where each file comes from (Hugging Face; the user downloads them from
/// Settings) and about how big it is. The reader's image half stays full
/// precision: its 8-bit version misreads long bubbles; its text half reads
/// as well 8-bit.
pub const MODEL_DOWNLOADS: &[(&str, &str, u64)] = &[
    (DETECTOR_FILE, "https://huggingface.co/mayocream/comic-text-detector-onnx/resolve/main/comic-text-detector.onnx", 94_669_756),
    (ENCODER_FILE, "https://huggingface.co/onnx-community/manga-ocr-base-ONNX/resolve/main/onnx/encoder_model.onnx", 343_400_000),
    (DECODER_FILE, "https://huggingface.co/onnx-community/manga-ocr-base-ONNX/resolve/main/onnx/decoder_model_int8.onnx", 29_627_936),
    (VOCAB_FILE, "https://huggingface.co/mayocream/manga-ocr-onnx/resolve/main/vocab.txt", 30_216),
];

/// Whether a folder has every model file.
pub fn installed(dir: &Path) -> bool {
    MODEL_FILES.iter().all(|f| dir.join(f).exists())
}

/// The detector's input size (it takes square pages).
const DETECT_SIZE: u32 = 1024;
/// A box counts when the detector is at least this sure.
const MIN_CONFIDENCE: f32 = 0.4;
/// Boxes overlapping more than this (intersection over union) are one.
const MAX_OVERLAP: f32 = 0.35;
/// The reader's input size.
const READ_SIZE: u32 = 224;
/// Token ids: start, end.
const START: i64 = 2;
const END: i64 = 3;
/// The longest text read from one box, in tokens.
const MAX_TOKENS: usize = 300;

/// A text box on a page: [left, top, right, bottom] in the page's pixels,
/// and what it says.
#[derive(Debug, Clone, PartialEq)]
pub struct TextBox {
    pub bbox: [f32; 4],
    pub vertical: bool,
    /// A rough font size in pixels (for showing the text over the page).
    pub font_size: f32,
    pub text: String,
}

/// ONNX Runtime's environment: started once and kept (it allows only one
/// per process, so models loaded again later reuse it).
fn environment() -> Result<ort::environment::Environment> {
    static ENVIRONMENT: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();
    if let Some(env) = ENVIRONMENT.get() {
        return Ok(env.clone());
    }
    let env = ort::init().with_name("kotoba-ocr").build().context("starting ONNX Runtime")?;
    Ok(ENVIRONMENT.get_or_init(|| env).clone())
}

pub struct MangaOcr {
    detector: Session,
    encoder: Session,
    decoder: Session,
    vocab: Vec<String>,
}

impl MangaOcr {
    /// Load the models from a folder holding `MODEL_FILES`.
    pub fn load(dir: &Path) -> Result<Self> {
        for file in MODEL_FILES {
            if !dir.join(file).exists() {
                bail!("text reading isn't installed ({file} missing)");
            }
        }
        let env = environment()?;
        let session = |file: &str| -> Result<Session> {
            #[allow(unused_mut)]
            let mut builder = Session::builder(&env).map_err(|e| anyhow::anyhow!("{e}"))?;
            // On the iPad: CoreML (the Neural Engine / GPU) where it can,
            // the CPU for the rest; its compiled models kept next to ours.
            #[cfg(target_os = "ios")]
            let mut builder = {
                let cache = dir.join("coreml-cache");
                let _ = std::fs::create_dir_all(&cache);
                builder
                    .with_execution_providers([ort::ep::CoreML::default()
                        .with_model_cache_dir(cache.display().to_string())
                        .build()])
                    .unwrap_or_else(|e| e.recover())
            };
            builder.commit_from_file(dir.join(file)).map_err(|e| anyhow::anyhow!("loading {file}: {e}"))
        };
        let vocab = std::fs::read_to_string(dir.join(VOCAB_FILE))?.lines().map(str::to_string).collect();
        Ok(Self { detector: session(DETECTOR_FILE)?, encoder: session(ENCODER_FILE)?, decoder: session(DECODER_FILE)?, vocab })
    }

    /// A page image file: its size and text boxes.
    pub fn read_file(&mut self, path: &Path) -> Result<(u32, u32, Vec<TextBox>)> {
        self.read_file_with(path, |_, _| {})
    }

    /// `read_file`, telling `progress` how many of the page's text boxes
    /// are read, of how many (0 of n once they're found).
    pub fn read_file_with(&mut self, path: &Path, progress: impl FnMut(usize, usize)) -> Result<(u32, u32, Vec<TextBox>)> {
        let page = image::open(path).with_context(|| format!("opening {}", path.display()))?;
        let (width, height) = page.dimensions();
        Ok((width, height, self.read_page_with(&page, progress)?))
    }

    /// Every text box on a page, read, in reading order (right to left,
    /// top to bottom).
    pub fn read_page(&mut self, page: &DynamicImage) -> Result<Vec<TextBox>> {
        self.read_page_with(page, |_, _| {})
    }

    /// `read_page`, telling `progress` how many boxes are read, of how many.
    pub fn read_page_with(&mut self, page: &DynamicImage, mut progress: impl FnMut(usize, usize)) -> Result<Vec<TextBox>> {
        let mut boxes = self.detect(page)?;
        // Right to left by column, then top to bottom.
        boxes.sort_by(|a, b| {
            let column = |r: &[f32; 4]| -(r[2] / 120.0).floor();
            column(a).partial_cmp(&column(b)).unwrap_or(std::cmp::Ordering::Equal).then(a[1].total_cmp(&b[1]))
        });
        let mut read = Vec::new();
        let total = boxes.len();
        progress(0, total);
        for (n, bbox) in boxes.into_iter().enumerate() {
            let text = self.read_box(page, bbox)?;
            progress(n + 1, total);
            if text.trim().is_empty() {
                continue;
            }
            let (w, h) = (bbox[2] - bbox[0], bbox[3] - bbox[1]);
            let vertical = h >= w;
            // Characters across the short side: a rough size per character.
            let chars = text.chars().count().max(1) as f32;
            let font_size = if vertical { (w * 0.8).min(h / chars * 1.2) } else { (h * 0.8).min(w / chars * 1.2) };
            read.push(TextBox { bbox, vertical, font_size: font_size.max(8.0), text });
        }
        Ok(read)
    }

    /// Where the text is: boxes in the page's pixels.
    fn detect(&mut self, page: &DynamicImage) -> Result<Vec<[f32; 4]>> {
        let (pw, ph) = page.dimensions();
        // Fit into the square, padded at the right and bottom.
        let scale = (DETECT_SIZE as f32 / pw as f32).min(DETECT_SIZE as f32 / ph as f32);
        let (w, h) = (((pw as f32 * scale).round() as u32).max(1), ((ph as f32 * scale).round() as u32).max(1));
        let resized = page.resize_exact(w, h, FilterType::Triangle).to_rgb8();
        let size = DETECT_SIZE as usize;
        let mut data = vec![0f32; 3 * size * size];
        for (x, y, pixel) in resized.enumerate_pixels() {
            for c in 0..3 {
                data[c * size * size + y as usize * size + x as usize] = pixel[c] as f32 / 255.0;
            }
        }
        let input = Tensor::from_array(([1usize, 3, size, size], data))?;
        let outputs = self.detector.run(ort::inputs!["images" => input])?;
        let (shape, values) = outputs["blk"].try_extract_tensor::<f32>()?;
        let stride = shape[2] as usize;
        let mut found: Vec<([f32; 4], f32)> = values
            .chunks(stride)
            .filter_map(|row| {
                let confidence = row[4] * row[5..].iter().cloned().fold(0f32, f32::max);
                if confidence < MIN_CONFIDENCE {
                    return None;
                }
                let (cx, cy, bw, bh) = (row[0], row[1], row[2], row[3]);
                let bbox = [
                    ((cx - bw / 2.0) / scale).clamp(0.0, pw as f32),
                    ((cy - bh / 2.0) / scale).clamp(0.0, ph as f32),
                    ((cx + bw / 2.0) / scale).clamp(0.0, pw as f32),
                    ((cy + bh / 2.0) / scale).clamp(0.0, ph as f32),
                ];
                (bbox[2] - bbox[0] > 4.0 && bbox[3] - bbox[1] > 4.0).then_some((bbox, confidence))
            })
            .collect();
        // Most sure first; drop boxes mostly covering a surer one.
        found.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut kept: Vec<[f32; 4]> = Vec::new();
        for (bbox, _) in found {
            if kept.iter().all(|k| overlap(k, &bbox) <= MAX_OVERLAP) {
                kept.push(bbox);
            }
        }
        Ok(kept)
    }

    /// What a box says.
    fn read_box(&mut self, page: &DynamicImage, bbox: [f32; 4]) -> Result<String> {
        let (x, y) = (bbox[0].floor() as u32, bbox[1].floor() as u32);
        let (w, h) = (((bbox[2] - bbox[0]).ceil() as u32).max(1), ((bbox[3] - bbox[1]).ceil() as u32).max(1));
        // Grey, as manga-ocr reads, then to its square input.
        let crop = page.crop_imm(x, y, w, h).grayscale().resize_exact(READ_SIZE, READ_SIZE, FilterType::Triangle).to_luma8();
        let size = READ_SIZE as usize;
        let mut data = vec![0f32; 3 * size * size];
        for (px, py, pixel) in crop.enumerate_pixels() {
            let v = (pixel[0] as f32 / 255.0 - 0.5) / 0.5;
            for c in 0..3 {
                data[c * size * size + py as usize * size + px as usize] = v;
            }
        }
        let input = Tensor::from_array(([1usize, 3, size, size], data))?;
        let encoded = self.encoder.run(ort::inputs!["pixel_values" => input])?;
        let (hidden_shape, hidden) = encoded["last_hidden_state"].try_extract_tensor::<f32>()?;
        let hidden_shape: Vec<usize> = hidden_shape.iter().map(|d| *d as usize).collect();
        let hidden = hidden.to_vec();
        drop(encoded);
        // Write the text a token at a time (greedy), until the end token.
        let mut ids: Vec<i64> = vec![START];
        while ids.len() < MAX_TOKENS {
            let input_ids = Tensor::from_array(([1usize, ids.len()], ids.clone()))?;
            let states = Tensor::from_array(([hidden_shape[0], hidden_shape[1], hidden_shape[2]], hidden.clone()))?;
            let out = self.decoder.run(ort::inputs!["input_ids" => input_ids, "encoder_hidden_states" => states])?;
            let (shape, logits) = out["logits"].try_extract_tensor::<f32>()?;
            let vocab = shape[2] as usize;
            let last = &logits[(ids.len() - 1) * vocab..ids.len() * vocab];
            let next = last.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i as i64).unwrap_or(END);
            if next == END {
                break;
            }
            ids.push(next);
        }
        Ok(self.text_of(&ids[1..]))
    }

    /// Tokens to text, tidied as manga-ocr does: no spaces, "…" as dots,
    /// half-width letters and digits as full-width.
    fn text_of(&self, ids: &[i64]) -> String {
        let mut text = String::new();
        for &id in ids {
            let Some(token) = self.vocab.get(id as usize) else { continue };
            if token.starts_with('[') && token.ends_with(']') {
                continue; // [PAD], [UNK], [CLS]…
            }
            text.push_str(token.trim_start_matches("##"));
        }
        let text: String = text.split_whitespace().collect::<String>().replace('…', "...");
        text.chars()
            .map(|c| match c {
                '!'..='~' => char::from_u32(c as u32 - 0x21 + 0xFF01).unwrap_or(c),
                c => c,
            })
            .collect()
    }
}

/// Intersection over union of two boxes.
fn overlap(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let iw = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let ih = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let inter = iw * ih;
    let area = |r: &[f32; 4]| (r[2] - r[0]) * (r[3] - r[1]);
    inter / (area(a) + area(b) - inter).max(1e-6)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real page (network-free, needs the models): KOTOBA_OCR_MODELS (the
    /// folder) and KOTOBA_OCR_PAGE (an image).
    /// `cargo test -p manga_ocr --release -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_a_real_page() {
        let dir = std::env::var("KOTOBA_OCR_MODELS").expect("KOTOBA_OCR_MODELS");
        let page = image::open(std::env::var("KOTOBA_OCR_PAGE").expect("KOTOBA_OCR_PAGE")).unwrap();
        let started = std::time::Instant::now();
        let mut ocr = MangaOcr::load(Path::new(&dir)).unwrap();
        println!("loaded in {:?}", started.elapsed());
        let started = std::time::Instant::now();
        let boxes = ocr.read_page(&page).unwrap();
        println!("{} boxes in {:?}", boxes.len(), started.elapsed());
        for b in &boxes {
            println!("  {:?} {} {:.0}px  {}", b.bbox.map(|v| v.round()), if b.vertical { "縦" } else { "横" }, b.font_size, b.text);
        }
    }

    #[test]
    fn half_width_becomes_full_width() {
        let ocr_like = |s: &str| -> String {
            s.chars().map(|c| match c { '!'..='~' => char::from_u32(c as u32 - 0x21 + 0xFF01).unwrap_or(c), c => c }).collect()
        };
        assert_eq!(ocr_like("A1!"), "Ａ１！");
    }
}
