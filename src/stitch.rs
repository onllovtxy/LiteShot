use crate::image_buf::ImageBuf;

const MAX_STITCH_HEIGHT: u32 = 30_000;
const SCROLLBAR_GUARD_PX: usize = 20;
const PREVIEW_WIDTH: u32 = 128;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StitchOutcome {
    Initialized,
    Appended(u32),
    Unchanged,
    NoMatch,
    LimitReached,
}

/// Incremental vertical scrolling screenshot stitcher with sticky header/footer handling.
pub struct StitchState {
    pub width: u32,
    pub frame_count: u32,
    pub canvas: Vec<u8>,
    pub height: u32,
    pub preview: ImageBuf,
    last_frame: ImageBuf,
    last_luma: Vec<u8>,
    sample_w: usize,
    sticky_top: u32,
    sticky_bottom: u32,
    sticky_detected: bool,
    finalized: bool,
}

impl StitchState {
    pub fn new(first: ImageBuf) -> Self {
        let width = first.width;
        let height = first.height;
        let sample_w = effective_sample_width(width);
        let last_luma = to_luma_rows(&first, sample_w);
        let canvas = first.bgra.clone();
        let preview = first.scale_to_width(PREVIEW_WIDTH);
        Self {
            width,
            frame_count: 1,
            canvas,
            height,
            preview,
            last_frame: first,
            last_luma,
            sample_w,
            sticky_top: 0,
            sticky_bottom: 0,
            sticky_detected: false,
            finalized: false,
        }
    }

    pub fn push_frame(&mut self, frame: ImageBuf) -> StitchOutcome {
        if frame.width != self.width || frame.height != self.height_of_frame() {
            return StitchOutcome::NoMatch;
        }
        if self.height >= MAX_STITCH_HEIGHT {
            return StitchOutcome::LimitReached;
        }

        let new_luma = to_luma_rows(&frame, self.sample_w);
        let fh = frame.height as usize;

        // Check if virtually identical frame (no scroll happened).
        let overall_diff = band_mad(&self.last_luma, 0, &new_luma, 0, fh, self.sample_w);
        if overall_diff < 0.7 {
            return StitchOutcome::Unchanged;
        }

        // Detect sticky header/footer bands from first changed pair (and refine safely).
        let (cand_top, cand_bot) =
            detect_sticky_bands(&self.last_luma, &new_luma, fh, self.sample_w);
        if !self.sticky_detected {
            self.sticky_top = cand_top;
            self.sticky_bottom = cand_bot;
            self.sticky_detected = true;
        } else {
            // Only shrink sticky bands if content previously flagged as sticky actually moved.
            self.sticky_top = self.sticky_top.min(cand_top);
            self.sticky_bottom = self.sticky_bottom.min(cand_bot);
        }

        let top = self.sticky_top as usize;
        let bot = self.sticky_bottom as usize;
        if fh <= top + bot + 24 {
            return StitchOutcome::NoMatch;
        }
        let body_h = fh - top - bot;

        // Check body region alone for identity (in case cursor blinked / clock ticked in footer).
        if band_mad(&self.last_luma, top, &new_luma, top, body_h, self.sample_w) < 0.8 {
            return StitchOutcome::Unchanged;
        }

        // Estimate downward scroll offset `dy` (rows shifted upward in new frame).
        let Some(dy) = find_vertical_shift(&self.last_luma, &new_luma, top, body_h, self.sample_w)
        else {
            return StitchOutcome::NoMatch;
        };

        if dy == 0 {
            return StitchOutcome::Unchanged;
        }

        let append_rows = (dy as u32).min(MAX_STITCH_HEIGHT.saturating_sub(self.height));
        if append_rows == 0 {
            return StitchOutcome::LimitReached;
        }

        // Replace any previously provisional footer zone by slicing canvas back before appending.
        let base_rows = if self.finalized {
            self.height.saturating_sub(self.sticky_bottom)
        } else {
            self.height.saturating_sub(self.sticky_bottom)
        };
        let row_bytes = self.width as usize * 4;
        let content_end = base_rows as usize * row_bytes;
        self.canvas.truncate(content_end);

        // Append newly revealed body rows from new frame: [fh - bot - dy .. fh - bot].
        let src_start = fh - bot - append_rows as usize;
        let src_end = src_start + append_rows as usize;
        self.canvas
            .extend_from_slice(&frame.bgra[src_start * row_bytes..src_end * row_bytes]);

        // Re-append latest footer rows so live preview always shows full bottom cleanly.
        if bot > 0 {
            let footer_start = fh - bot;
            self.canvas
                .extend_from_slice(&frame.bgra[footer_start * row_bytes..fh * row_bytes]);
        }

        self.height = (self.canvas.len() / row_bytes) as u32;
        self.frame_count += 1;
        self.last_frame = frame;
        self.last_luma = new_luma;
        self.finalized = true;

        // Update lightweight preview strip (keep full image scaled to PREVIEW_WIDTH).
        self.rebuild_preview();

        StitchOutcome::Appended(append_rows)
    }

    pub fn height_of_frame(&self) -> u32 {
        self.last_frame.height
    }

    pub fn to_image_buf(&self) -> ImageBuf {
        ImageBuf {
            width: self.width,
            height: self.height,
            bgra: self.canvas.clone(),
        }
    }

    pub fn rebuild_preview(&mut self) {
        let full = ImageBuf {
            width: self.width,
            height: self.height,
            bgra: std::mem::take(&mut self.canvas),
        };
        self.preview = full.scale_to_width(PREVIEW_WIDTH);
        self.canvas = full.bgra;
    }
}

fn effective_sample_width(width: u32) -> usize {
    let usable = (width as usize).saturating_sub(if width > 120 { SCROLLBAR_GUARD_PX } else { 0 });
    usable.max(1).min(320)
}

/// Subsampled horizontal grayscale rows (`height * sample_w`) for ultra-fast matching.
fn to_luma_rows(img: &ImageBuf, sample_w: usize) -> Vec<u8> {
    let h = img.height as usize;
    let w = img.width as usize;
    let usable_w = w
        .saturating_sub(if w > 120 { SCROLLBAR_GUARD_PX } else { 0 })
        .max(1);
    let mut out = vec![0u8; h * sample_w];
    for y in 0..h {
        let row_off = y * w * 4;
        let out_off = y * sample_w;
        for sx in 0..sample_w {
            let x = (sx * usable_w) / sample_w;
            let idx = row_off + x * 4;
            let b = img.bgra[idx] as u32;
            let g = img.bgra[idx + 1] as u32;
            let r = img.bgra[idx + 2] as u32;
            out[out_off + sx] = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
        }
    }
    out
}

fn row_mad(a: &[u8], ay: usize, b: &[u8], by: usize, sw: usize) -> f32 {
    let a_off = ay * sw;
    let b_off = by * sw;
    let mut sum = 0u32;
    for x in 0..sw {
        sum += a[a_off + x].abs_diff(b[b_off + x]) as u32;
    }
    sum as f32 / sw as f32
}

fn band_mad(a: &[u8], ay: usize, b: &[u8], by: usize, rows: usize, sw: usize) -> f32 {
    if rows == 0 {
        return 0.0;
    }
    let step = (rows / 48).max(1);
    let mut sum = 0f32;
    let mut count = 0u32;
    let mut y = 0;
    while y < rows {
        sum += row_mad(a, ay + y, b, by + y, sw);
        count += 1;
        y += step;
    }
    sum / count.max(1) as f32
}

fn row_energy(luma: &[u8], y: usize, sw: usize) -> f32 {
    let off = y * sw;
    let mut sum = 0u32;
    for x in 1..sw {
        sum += luma[off + x].abs_diff(luma[off + x - 1]) as u32;
    }
    sum as f32 / (sw.saturating_sub(1)).max(1) as f32
}

/// Detects fixed top header & bottom footer heights that remained identical between frames.
fn detect_sticky_bands(prev: &[u8], next: &[u8], h: usize, sw: usize) -> (u32, u32) {
    let max_top = (h as f32 * 0.30) as usize;
    let max_bot = (h as f32 * 0.25) as usize;

    let mut top = 0usize;
    while top < max_top && row_mad(prev, top, next, top, sw) < 1.8 {
        top += 1;
    }
    // Avoid swallowing a big uniform white margin into sticky header unless followed by edge.
    let mut bot = 0usize;
    while bot < max_bot && row_mad(prev, h - 1 - bot, next, h - 1 - bot, sw) < 1.8 {
        bot += 1;
    }
    // Require a small safety threshold: ignore tiny 1-3px flat edges at screen border.
    if top < 4 {
        top = 0;
    }
    if bot < 4 {
        bot = 0;
    }
    // If more than 45% of body appeared identical, don't eat half the image as sticky.
    if top + bot > h / 2 {
        return (0, 0);
    }
    (top as u32, bot as u32)
}

/// Searches for vertical downward shift `dy` such that `prev[y + dy] ≈ next[y]` inside body.
fn find_vertical_shift(
    prev: &[u8],
    next: &[u8],
    top: usize,
    body_h: usize,
    sw: usize,
) -> Option<usize> {
    let min_overlap = (body_h / 5).max(32).min(body_h.saturating_sub(1));
    let max_dy = body_h.saturating_sub(min_overlap);
    if max_dy == 0 {
        return None;
    }

    // Pick a high-texture anchor row window in the lower-middle of `next` (most likely to overlap
    // with the previous frame when scrolling downward).
    let anchor_h = 20.min(body_h / 4).max(8);
    let search_lo = top + body_h / 8;
    let search_hi = top + (body_h * 5) / 8;

    let mut best_anchor = search_lo;
    let mut best_energy = -1.0f32;
    for y in (search_lo..search_hi.saturating_sub(anchor_h)).step_by(4) {
        let mut e = 0.0f32;
        for k in 0..anchor_h {
            e += row_energy(next, y + k, sw);
        }
        if e > best_energy {
            best_energy = e;
            best_anchor = y;
        }
    }

    // Coarse search with step 2 on the anchor strip, collecting top candidate offsets.
    let mut best_dy = 0usize;
    let mut best_score = f32::MAX;

    for dy in (1..=max_dy).step_by(2) {
        let py = best_anchor + dy;
        if py + anchor_h > top + body_h {
            break;
        }
        let s = fast_strip_mad(prev, py, next, best_anchor, anchor_h, sw, 2);
        if s < best_score {
            best_score = s;
            best_dy = dy;
        }
    }

    // Fine refine around best_dy ± 3 with step 1.
    let r_lo = best_dy.saturating_sub(3).max(1);
    let r_hi = (best_dy + 3).min(max_dy);
    let mut refined_dy = best_dy;
    let mut refined_score = f32::MAX;
    for dy in r_lo..=r_hi {
        let py = best_anchor + dy;
        if py + anchor_h > top + body_h {
            break;
        }
        let s = fast_strip_mad(prev, py, next, best_anchor, anchor_h, sw, 1);
        if s < refined_score {
            refined_score = s;
            refined_dy = dy;
        }
    }

    if refined_dy == 0 {
        return None;
    }

    // Full overlap verification across multiple rows (prevents false match on uniform lines).
    let overlap = body_h - refined_dy;
    if overlap < min_overlap {
        return None;
    }
    let verify_err = full_overlap_error(prev, top + refined_dy, next, top, overlap, sw);
    if verify_err <= 8.5 {
        return Some(refined_dy);
    }

    // Fallback: exhaustive scan with a second anchor strip in upper-middle if first anchor hit a
    // repeating banner or animated element.
    let mut fallback_dy = None;
    let mut fallback_err = f32::MAX;
    let step = (max_dy / 180).max(1);
    for dy in (1..=max_dy).step_by(step) {
        let ov = body_h - dy;
        if ov < min_overlap {
            break;
        }
        let err = full_overlap_error(prev, top + dy, next, top, ov, sw);
        if err < fallback_err {
            fallback_err = err;
            fallback_dy = Some(dy);
        }
    }
    if let Some(fdy) = fallback_dy {
        let mut best_f = fdy;
        let mut best_fe = fallback_err;
        for dy in fdy.saturating_sub(step)..=(fdy + step).min(max_dy) {
            if dy == 0 {
                continue;
            }
            let ov = body_h - dy;
            if ov < min_overlap {
                break;
            }
            let err = full_overlap_error(prev, top + dy, next, top, ov, sw);
            if err < best_fe {
                best_fe = err;
                best_f = dy;
            }
        }
        if best_fe <= 9.5 {
            return Some(best_f);
        }
    }

    None
}

fn fast_strip_mad(
    prev: &[u8],
    py: usize,
    next: &[u8],
    ny: usize,
    rows: usize,
    sw: usize,
    row_step: usize,
) -> f32 {
    let mut sum = 0f32;
    let mut cnt = 0u32;
    let mut k = 0;
    while k < rows {
        sum += row_mad(prev, py + k, next, ny + k, sw);
        cnt += 1;
        k += row_step;
    }
    sum / cnt.max(1) as f32
}

fn full_overlap_error(
    prev: &[u8],
    py: usize,
    next: &[u8],
    ny: usize,
    overlap: usize,
    sw: usize,
) -> f32 {
    let sample_rows = 32usize.min(overlap).max(1);
    let mut errors = Vec::with_capacity(sample_rows);
    for i in 0..sample_rows {
        let off = (i * (overlap - 1)) / sample_rows.saturating_sub(1).max(1);
        errors.push(row_mad(prev, py + off, next, ny + off, sw));
    }
    errors.sort_by(|a, b| a.total_cmp(b));
    // Ignore a small fraction of outlier rows from text antialiasing, blinking carets, or
    // subpixel DPI-scaling edges. A single sharp text row used to outweigh the 31 clean rows
    // and falsely reject an otherwise exact scroll overlap.
    let trim = (sample_rows / 8).min(sample_rows.saturating_sub(1));
    let keep = (sample_rows - trim).max(1);
    let trimmed_mean = errors[..keep].iter().sum::<f32>() / keep as f32;
    let p80 = errors[(sample_rows * 4 / 5).min(sample_rows - 1)];
    trimmed_mean * 0.7 + p80 * 0.3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_synthetic_doc(width: u32, doc_h: u32) -> ImageBuf {
        let mut bgra = vec![0u8; (width * doc_h * 4) as usize];
        for y in 0..doc_h {
            // Deterministic varied texture per row so scroll shift is unambiguous.
            let band = y / 18;
            let bar_w = 20 + ((band * 37) % (width - 40));
            let base_r = ((band * 53 + 20) % 230) as u8;
            let base_g = ((band * 97 + 40) % 230) as u8;
            let base_b = ((band * 151 + 60) % 230) as u8;
            let is_gap = (y % 18) < 5;
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                if is_gap {
                    bgra[idx] = 248;
                    bgra[idx + 1] = 248;
                    bgra[idx + 2] = 250;
                    bgra[idx + 3] = 255;
                } else if x > 12 && x < bar_w {
                    bgra[idx] = base_b;
                    bgra[idx + 1] = base_g;
                    bgra[idx + 2] = base_r;
                    bgra[idx + 3] = 255;
                } else {
                    bgra[idx] = 255;
                    bgra[idx + 1] = 255;
                    bgra[idx + 2] = 255;
                    bgra[idx + 3] = 255;
                }
            }
        }
        ImageBuf {
            width,
            height: doc_h,
            bgra,
        }
    }

    #[test]
    fn stitches_exact_scroll_steps() {
        let doc = make_synthetic_doc(240, 600);
        let f0 = doc.crop(0, 0, 240, 260);
        let f1 = doc.crop(0, 90, 240, 260);
        let f2 = doc.crop(0, 180, 240, 260);

        let mut st = StitchState::new(f0);
        assert_eq!(st.push_frame(f1.clone()), StitchOutcome::Appended(90));
        assert_eq!(st.push_frame(f1), StitchOutcome::Unchanged);
        assert_eq!(st.push_frame(f2), StitchOutcome::Appended(90));
        assert_eq!(st.height, 440);
        assert_eq!(st.frame_count, 3);
    }

    #[test]
    fn stitches_with_sticky_header_and_footer() {
        let doc = make_synthetic_doc(240, 700);
        let header = make_synthetic_doc(240, 28);
        let footer = make_synthetic_doc(240, 24);
        let compose = |offset_y: u32| -> ImageBuf {
            let mut bgra = Vec::with_capacity(240 * 300 * 4);
            bgra.extend_from_slice(&header.bgra);
            let body = doc.crop(0, offset_y, 240, 248);
            bgra.extend_from_slice(&body.bgra);
            bgra.extend_from_slice(&footer.bgra);
            ImageBuf {
                width: 240,
                height: 300,
                bgra,
            }
        };

        let mut st = StitchState::new(compose(0));
        let out = st.push_frame(compose(72));
        match out {
            StitchOutcome::Appended(dy) => assert!(
                (dy as i32 - 72).abs() <= 2,
                "expected ~72 appended, got {dy}"
            ),
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert!((st.height as i32 - 372).abs() <= 2);
    }
    #[test]
    fn tolerates_antialiasing_outlier_rows_in_verification() {
        let mut prev = vec![128u8; 160 * 64];
        let mut next = vec![128u8; 160 * 64];
        // Build a vertical gradient shifted by 24 rows.
        for y in 0..64usize {
            for x in 0..160usize {
                prev[y * 160 + x] = ((y * 3 + x / 7) % 251) as u8;
                next[y * 160 + x] = (((y + 24) * 3 + x / 7) % 251) as u8;
            }
        }
        // Simulate one sharp antialiasing/blinking outlier row inside the overlap.
        for x in 0..160usize {
            next[12 * 160 + x] = 255 - next[12 * 160 + x];
        }
        let err = full_overlap_error(&prev, 24, &next, 0, 40, 160);
        assert!(err < 8.5, "robust overlap error too high: {err}");
    }
}
