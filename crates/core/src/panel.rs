//! A mined manga card's picture: the panel a text box's speech bubble is
//! in, found from the page itself (no AI). The bubble is found first (its
//! inside spread from the text to its outline), then its panel: by the
//! panel's borders, else by cutting the page along its gutters. When
//! there's no clear panel (art to the page's edges, text on a gutter, a
//! "panel" that's most of the page or just the bubble), a generous crop
//! around the bubble instead. The whole bubble is always in the picture,
//! with art around it.

use image::{DynamicImage, GenericImageView, GrayImage};

/// A rectangle in the page's pixels: left, top, right, bottom.
pub type Rect = [u32; 4];

/// The page is looked at this small (longest side), for speed.
const WORK_SIZE: u32 = 700;
/// Paper is within this much of the paper's colour (measured at the page's
/// edges: scans are often grey or yellowed, not white).
const PAPER_RANGE: u8 = 28;
/// Edges darker than this aren't paper: art to the edges, no gutters.
const MIN_PAPER: u8 = 160;
/// A "panel" bigger than this share of the page is likely several (art
/// joining them, no gutter between): the crop around the box is better.
const MAX_SHARE: f64 = 0.5;

/// Where the box `bubble` (page pixels: x1, y1, x2, y2: the text, as it was
/// read) sits: its panel with a little room around it, else a crop around
/// it with art to see. Either way the whole speech bubble is in it, not
/// just the text.
pub fn crop_for(page: &DynamicImage, bubble: [f64; 4]) -> Rect {
    let (width, height) = page.dimensions();
    if width == 0 || height == 0 {
        return [0, 0, width, height];
    }
    let work = Work::new(page);
    let back = |v: f64, max: u32| ((v / work.factor).round().max(0.0) as u32).min(max);
    let small_text = bubble.map(|v| v * work.factor);
    // The speech bubble around the text (its outline), else the text.
    let extent = work.bubble_extent(small_text);
    let page_extent = [back(extent[0], width), back(extent[1], height), back(extent[2], width), back(extent[3], height)];
    let Some(panel) = work.panel(extent) else { return around(page_extent, width, height) };
    let pad = (width.max(height) as f64 * 0.01) as u32;
    [
        back(panel[0], width).saturating_sub(pad),
        back(panel[1], height).saturating_sub(pad),
        (back(panel[2], width) + pad).min(width),
        (back(panel[3], height) + pad).min(height),
    ]
}

/// A mined card's picture: the panel of the box `bubble` on the page at
/// `path` (the box in `page_size` pixels, as the text was read), as a JPEG
/// at most `CARD_SIZE` on its longest side.
pub fn card_picture(path: &std::path::Path, page_size: (f64, f64), bubble: [f64; 4]) -> anyhow::Result<Vec<u8>> {
    use anyhow::Context;
    let page = image::open(path).with_context(|| format!("opening {}", path.display()))?;
    let (width, height) = page.dimensions();
    // The box in this image's pixels (the text may have been read on a
    // copy of another size).
    let (sx, sy) = if page_size.0 > 0.0 && page_size.1 > 0.0 {
        (width as f64 / page_size.0, height as f64 / page_size.1)
    } else {
        (1.0, 1.0)
    };
    let [x1, y1, x2, y2] = bubble;
    let [l, t, r, b] = crop_for(&page, [x1 * sx, y1 * sy, x2 * sx, y2 * sy]);
    let mut picture = page.crop_imm(l, t, (r - l).max(1), (b - t).max(1));
    if picture.width().max(picture.height()) > CARD_SIZE {
        picture = picture.resize(CARD_SIZE, CARD_SIZE, image::imageops::FilterType::Lanczos3);
    }
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85).encode_image(&picture.to_rgb8())?;
    Ok(bytes)
}

/// A card's picture is at most this big (longest side, pixels).
const CARD_SIZE: u32 = 1000;

/// A crop around the bubble (page pixels) with art to see: two and a half
/// times as wide and twice as tall, at least 45% of the page's width and a
/// third of its height, the bubble always whole in it.
fn around(bubble: Rect, width: u32, height: u32) -> Rect {
    let [x1, y1, x2, y2] = bubble.map(f64::from);
    let (cx, cy) = ((x1 + x2) / 2.0, (y1 + y2) / 2.0);
    let w = ((x2 - x1) * 2.5).max(width as f64 * 0.45).min(width as f64);
    let h = ((y2 - y1) * 2.0).max(height as f64 / 3.0).min(height as f64);
    let left = (cx - w / 2.0).clamp(0.0, width as f64 - w);
    let top = (cy - h / 2.0).clamp(0.0, height as f64 - h);
    let crop = [left as u32, top as u32, (left + w) as u32, (top + h) as u32];
    [crop[0].min(bubble[0]), crop[1].min(bubble[1]), crop[2].max(bubble[2]), crop[3].max(bubble[3])]
}

/// The page, small and a little blurred (paper texture and screentone dots
/// count less), to look for bubbles and panels in.
struct Work {
    small: GrayImage,
    factor: f64,
    w: usize,
    h: usize,
}

/// A bubble whose inside spreads past this many times the text's area is
/// open (text on the art, a bubble with gaps): the text is used instead.
const MAX_BUBBLE_GROWTH: f64 = 9.0;

impl Work {
    fn new(page: &DynamicImage) -> Self {
        let (width, height) = page.dimensions();
        let factor = (WORK_SIZE as f64 / width.max(height) as f64).min(1.0);
        let small: GrayImage = page
            .resize_exact(
                ((width as f64 * factor) as u32).max(1),
                ((height as f64 * factor) as u32).max(1),
                image::imageops::FilterType::Triangle,
            )
            .to_luma8();
        let small = image::imageops::blur(&small, 1.0);
        let (w, h) = (small.width() as usize, small.height() as usize);
        Self { small, factor, w, h }
    }

    /// The speech bubble around the text `text` (small pixels): its inside
    /// spread from the text over the bubble's own paper colour up to its
    /// outline, plus the outline. The text, with a margin, when that spills
    /// out (no closed outline).
    fn bubble_extent(&self, text: [f64; 4]) -> [f64; 4] {
        let (w, h) = (self.w, self.h);
        let clamp = |v: f64, max: usize| (v.round().max(0.0) as usize).min(max - 1);
        let [x1, y1, x2, y2] = text;
        let (bx1, by1, bx2, by2) = (clamp(x1, w), clamp(y1, h), clamp(x2, w), clamp(y2, h));
        let margin = ((x2 - x1).max(y2 - y1) * 0.15).max(3.0);
        let padded = [(x1 - margin).max(0.0), (y1 - margin).max(0.0), (x2 + margin).min(w as f64), (y2 + margin).min(h as f64)];
        // The bubble's paper: the light tone between the letters.
        let mut tones: Vec<u8> = (by1..=by2).flat_map(|y| (bx1..=bx2).map(move |x| (x, y))).map(|(x, y)| self.small.get_pixel(x as u32, y as u32).0[0]).collect();
        if tones.is_empty() {
            return padded;
        }
        tones.sort_unstable();
        let tone = tones[tones.len() * 9 / 10];
        if tone < MIN_PAPER {
            return padded; // White text on dark art: no bubble to find.
        }
        let light = tone.saturating_sub(PAPER_RANGE);
        let at = |x: usize, y: usize| y * w + x;
        let limit = (((x2 - x1) * (y2 - y1)).max(16.0) * MAX_BUBBLE_GROWTH) as usize;
        let mut seen = vec![false; w * h];
        let mut queue = std::collections::VecDeque::new();
        for y in by1..=by2 {
            for x in bx1..=bx2 {
                if self.small.get_pixel(x as u32, y as u32).0[0] >= light && !seen[at(x, y)] {
                    seen[at(x, y)] = true;
                    queue.push_back((x, y));
                }
            }
        }
        let (mut left, mut top, mut right, mut bottom) = (bx1, by1, bx2, by2);
        let mut count = 0;
        while let Some((x, y)) = queue.pop_front() {
            count += 1;
            if count > limit {
                return padded; // Spilled out: no closed bubble.
            }
            left = left.min(x);
            top = top.min(y);
            right = right.max(x);
            bottom = bottom.max(y);
            for (nx, ny) in neighbours(x, y, w, h) {
                let i = at(nx, ny);
                if !seen[i] && self.small.get_pixel(nx as u32, ny as u32).0[0] >= light {
                    seen[i] = true;
                    queue.push_back((nx, ny));
                }
            }
        }
        // Its outline too, and never less than the text with its margin.
        let line = 3.0;
        [
            (left as f64 - line).max(0.0).min(padded[0]),
            (top as f64 - line).max(0.0).min(padded[1]),
            ((right + 1) as f64 + line).min(w as f64).max(padded[2]),
            ((bottom + 1) as f64 + line).min(h as f64).max(padded[3]),
        ]
    }

    /// The panel the bubble `extent` (small pixels) is in, the bubble whole
    /// in it; none when there's no clear one, or when what's found is little
    /// more than the bubble (a picture of just text).
    fn panel(&self, extent: [f64; 4]) -> Option<[f64; 4]> {
        let (w, h) = (self.w, self.h);
        // The paper's colour: the brightness most of the page's edge has
        // (its margins), a bit below the brightest.
        let mut edge: Vec<u8> = Vec::with_capacity(2 * (w + h));
        for x in 0..w {
            edge.push(self.small.get_pixel(x as u32, 0).0[0]);
            edge.push(self.small.get_pixel(x as u32, (h - 1) as u32).0[0]);
        }
        for y in 0..h {
            edge.push(self.small.get_pixel(0, y as u32).0[0]);
            edge.push(self.small.get_pixel((w - 1) as u32, y as u32).0[0]);
        }
        edge.sort_unstable();
        let paper_tone = edge[edge.len() * 3 / 4];
        if paper_tone < MIN_PAPER {
            return None;
        }
        let white = paper_tone.saturating_sub(PAPER_RANGE);
        let paper: Vec<bool> = self.small.pixels().map(|p| p.0[0] >= white).collect();
        // Panels by their borders first (white insides stay whole), else by
        // cutting along gutters (textured paper, borderless panels).
        let found = by_borders(&paper, w, h, extent).or_else(|| by_cuts(&paper, w, h, extent))?;
        let area = |r: [f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
        (area(found) >= area(extent) * MIN_PANEL_OVER_BUBBLE).then_some(found)
    }
}

/// A panel must be at least this many times the bubble's area: less, and
/// the picture would be just the bubble's text.
const MIN_PANEL_OVER_BUBBLE: f64 = 2.2;

/// The panel (small pixels) with the bubble whole in it; none when it takes
/// most of the page.
fn with_box(panel: [f64; 4], [x1, y1, x2, y2]: [f64; 4], w: usize, h: usize) -> Option<[f64; 4]> {
    let left = panel[0].min(x1).max(0.0);
    let top = panel[1].min(y1).max(0.0);
    let right = panel[2].max(x2).min(w as f64);
    let bottom = panel[3].max(y2).min(h as f64);
    let share = (right - left) * (bottom - top) / (w * h) as f64;
    (share <= MAX_SHARE).then_some([left, top, right, bottom])
}

/// Panels by their borders: the gutters are the paper reachable from the
/// page's edges; the box's panel is what's connected to it that isn't
/// gutter.
fn by_borders(paper: &[bool], w: usize, h: usize, small_box: [f64; 4]) -> Option<[f64; 4]> {
    let at = |x: usize, y: usize| y * w + x;
    // Walls: anything not paper, thickened a pixel so hairline gaps in a
    // panel's border don't let the gutters leak in.
    let mut wall: Vec<bool> = paper.iter().map(|p| !p).collect();
    for y in 0..h {
        for x in 0..w {
            if !paper[at(x, y)] {
                for (nx, ny) in neighbours(x, y, w, h) {
                    wall[at(nx, ny)] = true;
                }
            }
        }
    }
    let mut gutter = vec![false; w * h];
    let mut queue = std::collections::VecDeque::new();
    let edges = (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)]));
    for (x, y) in edges {
        if !wall[at(x, y)] && !gutter[at(x, y)] {
            gutter[at(x, y)] = true;
            queue.push_back((x, y));
        }
    }
    while let Some((x, y)) = queue.pop_front() {
        for (nx, ny) in neighbours(x, y, w, h) {
            let i = at(nx, ny);
            if !wall[i] && !gutter[i] {
                gutter[i] = true;
                queue.push_back((nx, ny));
            }
        }
    }
    if gutter.iter().filter(|g| **g).count() < w * h / 50 {
        return None; // Hardly any gutter.
    }
    let clamp = |v: f64, max: usize| (v.round().max(0.0) as usize).min(max - 1);
    let [x1, y1, x2, y2] = small_box;
    let (bx1, by1, bx2, by2) = (clamp(x1, w), clamp(y1, h), clamp(x2, w), clamp(y2, h));
    let mut seen = vec![false; w * h];
    for y in by1..=by2 {
        for x in bx1..=bx2 {
            let i = at(x, y);
            if !gutter[i] && !seen[i] {
                seen[i] = true;
                queue.push_back((x, y));
            }
        }
    }
    if queue.is_empty() {
        return None;
    }
    let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
    while let Some((x, y)) = queue.pop_front() {
        left = left.min(x);
        top = top.min(y);
        right = right.max(x);
        bottom = bottom.max(y);
        for (nx, ny) in neighbours(x, y, w, h) {
            let i = at(nx, ny);
            if !gutter[i] && !seen[i] {
                seen[i] = true;
                queue.push_back((nx, ny));
            }
        }
    }
    // Gutter inside what was found: several panels joined (by a bubble
    // across a gutter, art touching): not one panel.
    let inside = (top..=bottom).map(|y| (left..=right).filter(|x| gutter[at(*x, y)]).count()).sum::<usize>();
    let share = inside as f64 / ((right - left + 1) * (bottom - top + 1)) as f64;
    if share > MAX_GUTTER_INSIDE {
        return None;
    }
    with_box([left as f64, top as f64, (right + 1) as f64, (bottom + 1) as f64], small_box, w, h)
}

/// More gutter than this inside a panel found by its borders: it's several.
const MAX_GUTTER_INSIDE: f64 = 0.02;

/// Panels by cutting along gutters (XY-cut).
fn by_cuts(paper: &[bool], w: usize, h: usize, small_box: [f64; 4]) -> Option<[f64; 4]> {
    // Cut into panels.
    let mut panels = Vec::new();
    let mut todo = vec![[0usize, 0, w, h]];
    while let Some(piece) = todo.pop() {
        match split(&paper, w, piece) {
            Some(parts) => todo.extend(parts),
            None => panels.push(trim(&paper, w, piece)),
        }
    }

    // The box's panel: the one it overlaps most.
    let [x1, y1, x2, y2] = small_box;
    let overlap = |[l, t, r, b]: [usize; 4]| {
        let ow = (x2.min(r as f64) - x1.max(l as f64)).max(0.0);
        let oh = (y2.min(b as f64) - y1.max(t as f64)).max(0.0);
        ow * oh
    };
    let best = panels.into_iter().max_by(|a, b| overlap(*a).total_cmp(&overlap(*b)))?;
    if overlap(best) <= 0.0 {
        return None; // Text on the gutter, in no panel.
    }
    with_box(best.map(|v| v as f64), small_box, w, h)
}

/// A row counts as gutter when this share of it is paper; a column, this
/// (lower: bubbles often cross the gutters between panels side by side).
const ROW_GUTTER: f64 = 0.92;
const COLUMN_GUTTER: f64 = 0.7;
/// Gutters this thin (pixels, small) or thinner are ignored.
const MIN_GUTTER: usize = 2;
/// Pieces narrower than this share of the page are art, not panels.
const MIN_PIECE: f64 = 0.06;

/// Cut a piece (left, top, right, bottom) along its gutters: rows first
/// (manga is read in tiers), else columns; none when it's one panel.
fn split(paper: &[bool], w: usize, piece: [usize; 4]) -> Option<Vec<[usize; 4]>> {
    let [l, t, r, b] = piece;
    let row_gutter = |y: usize| (l..r).filter(|x| paper[y * w + x]).count() as f64 >= (r - l) as f64 * ROW_GUTTER;
    let col_gutter = |x: usize| (t..b).filter(|y| paper[y * w + x]).count() as f64 >= (b - t) as f64 * COLUMN_GUTTER;
    let h_total = paper.len() / w;
    let rows = pieces(t, b, row_gutter, (h_total as f64 * MIN_PIECE) as usize);
    if rows.len() > 1 {
        return Some(rows.into_iter().map(|(t, b)| [l, t, r, b]).collect());
    }
    let cols = pieces(l, r, col_gutter, (w as f64 * MIN_PIECE) as usize);
    if cols.len() > 1 {
        return Some(cols.into_iter().map(|(l, r)| [l, t, r, b]).collect());
    }
    None
}

/// The stretches of `from..to` between gutters (`is_gutter`), keeping those
/// at least `min` long.
fn pieces(from: usize, to: usize, is_gutter: impl Fn(usize) -> bool, min: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut gutter_run = 0;
    for i in from..to {
        if is_gutter(i) {
            gutter_run += 1;
            if gutter_run > MIN_GUTTER {
                if let Some(s) = start.take() {
                    let end = i + 1 - gutter_run;
                    if end > s && end - s >= min {
                        out.push((s, end));
                    }
                }
            }
        } else {
            if start.is_none() {
                start = Some(i);
            }
            gutter_run = 0;
        }
    }
    if let Some(s) = start {
        if to - s >= min {
            out.push((s, to));
        }
    }
    out
}

/// A panel without the paper around it.
fn trim(paper: &[bool], w: usize, [mut l, mut t, mut r, mut b]: [usize; 4]) -> [usize; 4] {
    let ink_row = |y: usize, l: usize, r: usize| (l..r).any(|x| !paper[y * w + x]);
    let ink_col = |x: usize, t: usize, b: usize| (t..b).any(|y| !paper[y * w + x]);
    while t + 1 < b && !ink_row(t, l, r) {
        t += 1;
    }
    while b > t + 1 && !ink_row(b - 1, l, r) {
        b -= 1;
    }
    while l + 1 < r && !ink_col(l, t, b) {
        l += 1;
    }
    while r > l + 1 && !ink_col(r - 1, t, b) {
        r -= 1;
    }
    [l, t, r, b]
}

fn neighbours(x: usize, y: usize, w: usize, h: usize) -> impl Iterator<Item = (usize, usize)> {
    [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)].into_iter().filter_map(move |(dx, dy)| {
        let (nx, ny) = (x as i64 + dx, y as i64 + dy);
        (nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h).then_some((nx as usize, ny as usize))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GrayImage, Luma};

    /// A white page with four bordered panels (2 × 2), some art in each.
    fn page() -> DynamicImage {
        let mut img = GrayImage::from_pixel(1000, 1400, Luma([255]));
        let panels = [[40, 40, 480, 680], [520, 40, 960, 680], [40, 720, 480, 1360], [520, 720, 960, 1360]];
        for [l, t, r, b] in panels {
            for x in l..=r {
                for y in [t, t + 1, t + 2, b - 2, b - 1, b] {
                    img.put_pixel(x, y, Luma([0]));
                }
            }
            for y in t..=b {
                for x in [l, l + 1, l + 2, r - 2, r - 1, r] {
                    img.put_pixel(x, y, Luma([0]));
                }
            }
            // Some shading inside.
            for y in (t + 300)..(t + 400) {
                for x in (l + 50)..(l + 200) {
                    img.put_pixel(x, y, Luma([120]));
                }
            }
        }
        DynamicImage::ImageLuma8(img)
    }

    #[test]
    fn finds_the_bubbles_panel() {
        // A bubble inside the bottom-right panel.
        let crop = crop_for(&page(), [700.0, 800.0, 800.0, 1000.0]);
        assert!(crop[0] >= 490 && crop[0] <= 520, "{crop:?}");
        assert!(crop[1] >= 690 && crop[1] <= 720, "{crop:?}");
        assert!(crop[2] >= 955 && crop[3] >= 1355, "{crop:?}");
        assert!(crop[2] <= 1000 && crop[3] <= 1400, "{crop:?}");
    }

    #[test]
    fn no_gutters_crops_around_the_box() {
        // Art to the edges: grey everywhere.
        let page = DynamicImage::ImageLuma8(GrayImage::from_pixel(1000, 1400, Luma([90])));
        let crop = crop_for(&page, [450.0, 600.0, 550.0, 800.0]);
        assert!(crop[0] <= 450 && crop[1] <= 600 && crop[2] >= 550 && crop[3] >= 800, "{crop:?}");
        assert!(crop[2] - crop[0] >= 450 && crop[3] - crop[1] >= 466, "{crop:?}");
    }

    #[test]
    fn keeps_the_whole_bubble() {
        // A white page, one bordered panel, and a round-ish bubble whose
        // outline is well outside its text, half out of the panel.
        let mut img = GrayImage::from_pixel(1000, 1400, Luma([255]));
        for x in 100..=600 {
            for y in [100, 101, 102, 700, 701, 702] {
                img.put_pixel(x, y, Luma([0]));
            }
        }
        for y in 100..=702 {
            for x in [100, 101, 102, 598, 599, 600] {
                img.put_pixel(x, y, Luma([0]));
            }
        }
        // Art in the panel.
        for y in 300..650 {
            for x in 150..400 {
                img.put_pixel(x, y, Luma([110]));
            }
        }
        // The bubble: an outlined box 500..760 × 150..450, text in its middle.
        for x in 500..=760 {
            for y in [150, 151, 152, 448, 449, 450] {
                img.put_pixel(x, y, Luma([0]));
            }
        }
        for y in 150..=450 {
            for x in [500, 501, 502, 758, 759, 760] {
                img.put_pixel(x, y, Luma([0]));
            }
        }
        for y in (220..380).step_by(12) {
            for x in 590..670 {
                img.put_pixel(x, y, Luma([0]));
            }
        }
        let crop = crop_for(&DynamicImage::ImageLuma8(img), [590.0, 220.0, 670.0, 380.0]);
        // The whole bubble, outline included.
        assert!(crop[0] <= 500 && crop[1] <= 150 && crop[2] >= 760 && crop[3] >= 450, "{crop:?}");
    }

    /// Crops of real pages, to look at: KOTOBA_PANEL_PAGES = "page.jpg@x1,y1,x2,y2;…",
    /// written next to each page as crop-N.jpg. Run by hand.
    #[test]
    #[ignore]
    fn crops_of_real_pages() {
        let Ok(spec) = std::env::var("KOTOBA_PANEL_PAGES") else { return };
        for (n, item) in spec.split(';').enumerate() {
            let (path, rect) = item.split_once('@').unwrap();
            let v: Vec<f64> = rect.split(',').map(|x| x.parse().unwrap()).collect();
            let page = image::open(path).unwrap();
            let [l, t, r, b] = crop_for(&page, [v[0], v[1], v[2], v[3]]);
            println!("{path} {rect} -> {l},{t},{r},{b}");
            let out = std::path::Path::new(path).with_file_name(format!("crop-{n}.jpg"));
            page.crop_imm(l, t, r - l, b - t).to_rgb8().save(out).unwrap();
        }
    }
}
