use crate::image_buf::ImageBuf;

const MAX_STITCH_HEIGHT: u32 = 30_000;
const PREVIEW_WIDTH: u32 = 128;
const MAX_PREVIEW_HEIGHT: u32 = 4096;
const SAMPLE_COLS: usize = 128;
const VOTE_LANES: usize = 8;
const PROFILE_BINS: usize = 16;
const VERIFY_GRID_X: usize = 8;
const VERIFY_GRID_Y: usize = 8;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StitchOutcome {
    Initialized,
    Appended(u32),
    Unchanged,
    Deferred,
    ScrolledBack,
    NoMatch,
    LimitReached,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, Default)]
pub struct StitchMatchDiag {
    pub dy: i32,
    pub aligned_err: f32,
    pub zero_err: f32,
    pub residual_gain: f32,
    pub moving_blocks: usize,
    pub sticky_top: u32,
    pub sticky_bottom: u32,
}

/// Compact RGB row-sampled representation of a captured frame for sub-millisecond
/// change checks, multi-lane gradient patch voting, and active-column analysis.
struct SampledFrame {
    cols: usize,
    height: usize,
    /// Row-major `[r, g, b]` samples (`height * cols`).
    rgb: Vec<[u8; 3]>,
}

impl SampledFrame {
    fn from_image(img: &ImageBuf) -> Self {
        let w = img.width as usize;
        let h = img.height as usize;
        let cols = w.min(SAMPLE_COLS).max(1);
        let x_map: Vec<usize> = (0..cols)
            .map(|c| ((2 * c + 1) * w) / (2 * cols))
            .collect();
        let mut rgb = Vec::with_capacity(h * cols);
        for y in 0..h {
            let row_off = y * w * 4;
            for &x in &x_map {
                let idx = row_off + x * 4;
                rgb.push([img.bgra[idx + 2], img.bgra[idx + 1], img.bgra[idx]]);
            }
        }
        Self {
            cols,
            height: h,
            rgb,
        }
    }

    #[inline]
    fn row(&self, y: usize) -> &[[u8; 3]] {
        let off = y * self.cols;
        &self.rgb[off..off + self.cols]
    }
}

#[derive(Debug, Clone, Copy)]
struct VerifiedShift {
    dy: i32,
    aligned_err: f32,
    zero_err: f32,
    residual_gain: f32,
    agree_ratio: f32,
    moving_blocks: usize,
    moving_samples: u32,
}

/// Incremental vertical scrolling screenshot stitcher.
///
/// Key design principles learned from production open-source stitchers
/// (Snow Shot, ShareX, eSearch, long-screen):
/// - Multi-lane vertical gradient patch voting + active-column profile fallback so
///   static left/right sidebars, scrollbars, and sticky chrome never drown out the
///   moving pane's true displacement.
/// - Independent native-pixel block verification gated on *textured, moving* pixels
///   and compared directly against `dy = 0`, eliminating false matches on wide/sparse
///   pages and rejecting stationary animations (blinking carets, clocks, hover states).
/// - Bidirectional shift tracking (`viewport_pos` / `max_viewport_pos`) so accidental
///   upward scrolls or touchpad bounce-back never duplicate content.
/// - Post-shift sticky header/footer classification (comparing stationary vs shifted
///   hypotheses on active columns) and overlap-interior seam compositing to eliminate
///   bottom-edge shadows/fades and repeated sticky bars.
pub struct StitchState {
    pub width: u32,
    pub frame_count: u32,
    pub canvas: Vec<u8>,
    pub height: u32,
    pub preview: ImageBuf,
    pub last_diag: StitchMatchDiag,
    last_frame: ImageBuf,
    last_sampled: SampledFrame,
    viewport_pos: i64,
    max_viewport_pos: i64,
    last_dy: i32,
    sticky_top: u32,
    sticky_bottom: u32,
    sticky_detected: bool,
    pending_top_sticky: Option<(u32, u32)>,
}

impl StitchState {
    pub fn new(first: ImageBuf) -> Self {
        let width = first.width;
        let height = first.height;
        let last_sampled = SampledFrame::from_image(&first);
        let canvas = first.bgra.clone();
        let preview = build_preview(&canvas, width, height);
        Self {
            width,
            frame_count: 1,
            canvas,
            height,
            preview,
            last_diag: StitchMatchDiag::default(),
            last_frame: first,
            last_sampled,
            viewport_pos: 0,
            max_viewport_pos: 0,
            last_dy: 0,
            sticky_top: 0,
            sticky_bottom: 0,
            sticky_detected: false,
            pending_top_sticky: None,
        }
    }

    /// Replaces the initial frame before any scrolling has occurred (used to capture
    /// a fresh live frame once the selection overlay closes and target window focuses).
    pub fn reset_first_frame(&mut self, first: ImageBuf) {
        if self.frame_count != 1 || first.width != self.width || first.height != self.height {
            return;
        }
        self.last_sampled = SampledFrame::from_image(&first);
        self.canvas = first.bgra.clone();
        self.preview = build_preview(&self.canvas, self.width, self.height);
        self.last_frame = first;
    }

    /// Fast (<0.3ms) check whether `frame` is visually identical to the last committed frame.
    pub fn is_nearly_same_as_last(&self, frame: &ImageBuf) -> bool {
        if frame.width != self.width || frame.height != self.height_of_frame() {
            return false;
        }
        let sampled = SampledFrame::from_image(frame);
        frames_effectively_equal(&self.last_sampled, &sampled)
    }

    #[allow(dead_code)]
    pub fn sticky_bands(&self) -> (u32, u32) {
        (self.sticky_top, self.sticky_bottom)
    }

    pub fn push_frame(&mut self, frame: ImageBuf) -> StitchOutcome {
        self.push_frame_with_min_step(frame, 1)
    }

    /// Processes a newly captured frame. When `min_step > 1`, small downward increments
    /// below `min_step` return `StitchOutcome::Deferred` without mutating state so
    /// manual smooth-scroll micro-frames batch cleanly until motion advances or settles.
    pub fn push_frame_with_min_step(&mut self, frame: ImageBuf, min_step: u32) -> StitchOutcome {
        if frame.width != self.width || frame.height != self.height_of_frame() {
            return StitchOutcome::NoMatch;
        }
        if self.height >= MAX_STITCH_HEIGHT {
            return StitchOutcome::LimitReached;
        }

        let new_sampled = SampledFrame::from_image(&frame);
        if frames_effectively_equal(&self.last_sampled, &new_sampled) {
            return StitchOutcome::Unchanged;
        }

        let fh = frame.height as usize;
        if fh < 24 || frame.width < 16 {
            return StitchOutcome::NoMatch;
        }

        let Some(verified) = estimate_vertical_shift(
            &self.last_frame,
            &frame,
            &self.last_sampled,
            &new_sampled,
            self.last_dy,
        ) else {
            return StitchOutcome::NoMatch;
        };

        let dy = verified.dy;
        if dy == 0 {
            return StitchOutcome::Unchanged;
        }

        if dy < 0 {
            // User scrolled upward or touchpad bounced back: track viewport position
            // without duplicating content on the canvas.
            self.viewport_pos = (self.viewport_pos + dy as i64).max(0);
            self.last_dy = dy;
            self.last_frame = frame;
            self.last_sampled = new_sampled;
            self.last_diag = StitchMatchDiag {
                dy,
                aligned_err: verified.aligned_err,
                zero_err: verified.zero_err,
                residual_gain: verified.residual_gain,
                moving_blocks: verified.moving_blocks,
                sticky_top: self.sticky_top,
                sticky_bottom: self.sticky_bottom,
            };
            return StitchOutcome::ScrolledBack;
        }

        // Downward scroll (dy > 0).
        let new_pos = self.viewport_pos + dy as i64;
        if new_pos <= self.max_viewport_pos {
            // Still scrolling back through previously captured region after an upward scroll.
            self.viewport_pos = new_pos;
            self.last_dy = dy;
            self.last_frame = frame;
            self.last_sampled = new_sampled;
            return StitchOutcome::Unchanged;
        }

        let raw_growth = (new_pos - self.max_viewport_pos) as u32;
        if raw_growth < min_step.max(1) {
            return StitchOutcome::Deferred;
        }
        let append_rows = raw_growth.min(MAX_STITCH_HEIGHT.saturating_sub(self.height));
        if append_rows == 0 {
            return StitchOutcome::LimitReached;
        }

        // Detect sticky header/footer bands *after* confirming the verified shift `dy`,
        // restricted to actively scrolling columns so static sidebars never pollute rows.
        let (cand_top, cand_bot) =
            detect_sticky_bands_for_shift(&self.last_sampled, &new_sampled, dy as usize);
        self.update_sticky_bands(cand_top, cand_bot, fh as u32);

        let mut top = self.sticky_top as usize;
        let mut bot = self.sticky_bottom as usize;
        let growth = append_rows as usize;
        // Keep splice bounds strictly valid even on unusually large sticky regions.
        if bot + growth > fh {
            bot = fh.saturating_sub(growth);
        }
        if top + bot + growth > fh {
            top = fh.saturating_sub(bot + growth);
        }

        // Place the seam inside the clean middle of the overlap (pulling up above
        // any bottom-edge shadow/fade or sticky-footer boundary in the previous frame).
        let overlap_body = fh.saturating_sub(top + bot + growth);
        let seam_margin = (overlap_body / 4)
            .min(40)
            .min((self.height as usize).saturating_sub(bot));

        let row_bytes = self.width as usize * 4;
        let keep_rows = (self.height as usize).saturating_sub(bot + seam_margin);
        self.canvas.truncate(keep_rows * row_bytes);

        let src_start = fh - bot - growth - seam_margin;
        let src_end = fh - bot;
        self.canvas
            .extend_from_slice(&frame.bgra[src_start * row_bytes..src_end * row_bytes]);

        if bot > 0 {
            let footer_start = fh - bot;
            self.canvas
                .extend_from_slice(&frame.bgra[footer_start * row_bytes..fh * row_bytes]);
        }

        self.height = (self.canvas.len() / row_bytes) as u32;
        self.viewport_pos = self.max_viewport_pos + append_rows as i64;
        self.max_viewport_pos = self.viewport_pos;
        self.frame_count += 1;
        self.last_dy = dy;
        self.last_frame = frame;
        self.last_sampled = new_sampled;
        self.last_diag = StitchMatchDiag {
            dy,
            aligned_err: verified.aligned_err,
            zero_err: verified.zero_err,
            residual_gain: verified.residual_gain,
            moving_blocks: verified.moving_blocks,
            sticky_top: self.sticky_top,
            sticky_bottom: self.sticky_bottom,
        };

        self.rebuild_preview();
        StitchOutcome::Appended(append_rows)
    }

    fn update_sticky_bands(&mut self, cand_top: u32, cand_bot: u32, fh: u32) {
        let max_combined = (fh * 55) / 100;
        let (cand_top, cand_bot) = if cand_top + cand_bot > max_combined {
            let scale = max_combined as f32 / (cand_top + cand_bot).max(1) as f32;
            (
                (cand_top as f32 * scale) as u32,
                (cand_bot as f32 * scale) as u32,
            )
        } else {
            (cand_top, cand_bot)
        };

        if !self.sticky_detected {
            self.sticky_top = cand_top;
            self.sticky_bottom = cand_bot;
            self.sticky_detected = true;
            self.pending_top_sticky = None;
            return;
        }

        // Shrink sticky top immediately if previously flagged rows start scrolling.
        if cand_top < self.sticky_top {
            self.sticky_top = cand_top;
            self.pending_top_sticky = None;
        } else if cand_top > self.sticky_top + 4 {
            // Support delayed CSS `position: sticky` headers that pin after scrolling down:
            // adopt a larger top sticky band once confirmed on 2 consecutive scroll frames.
            match self.pending_top_sticky {
                Some((prev_cand, count)) if prev_cand.abs_diff(cand_top) <= 6 => {
                    if count + 1 >= 2 {
                        self.sticky_top = prev_cand.min(cand_top);
                        self.pending_top_sticky = None;
                    } else {
                        self.pending_top_sticky = Some((cand_top, count + 1));
                    }
                }
                _ => {
                    self.pending_top_sticky = Some((cand_top, 1));
                }
            }
        }

        // Bottom sticky chrome can appear/disappear cleanly because we re-splice the footer
        // on every frame; clamp if content moves through it.
        if cand_bot < self.sticky_bottom {
            self.sticky_bottom = cand_bot;
        } else if self.sticky_bottom == 0 && cand_bot >= 8 {
            self.sticky_bottom = cand_bot;
        }

        if self.sticky_top + self.sticky_bottom > max_combined {
            self.sticky_bottom = max_combined.saturating_sub(self.sticky_top);
        }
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
        self.preview = build_preview(&self.canvas, self.width, self.height);
    }
}

/// Fast box/point thumbnail generator that caps height to `MAX_PREVIEW_HEIGHT` so
/// Direct2D `CreateBitmap` never exceeds GPU texture limits on ultra-tall captures.
fn build_preview(bgra: &[u8], width: u32, height: u32) -> ImageBuf {
    if width == 0 || height == 0 {
        return ImageBuf {
            width: 0,
            height: 0,
            bgra: Vec::new(),
        };
    }
    let mut dst_w = PREVIEW_WIDTH.min(width).max(1);
    let mut dst_h = ((height as f64 * dst_w as f64) / width as f64)
        .round()
        .max(1.0) as u32;
    if dst_h > MAX_PREVIEW_HEIGHT {
        dst_h = MAX_PREVIEW_HEIGHT;
        dst_w = ((width as f64 * dst_h as f64) / height as f64)
            .round()
            .max(16.0) as u32;
    }

    let w = width as usize;
    let h = height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 4];
    let x_map: Vec<usize> = (0..dw)
        .map(|dx| (((dx * 2 + 1) * w) / (2 * dw)).min(w - 1))
        .collect();
    for dy in 0..dh {
        let sy = (((dy * 2 + 1) * h) / (2 * dh)).min(h - 1);
        let src_row = sy * w * 4;
        let dst_row = dy * dw * 4;
        for dx in 0..dw {
            let si = src_row + x_map[dx] * 4;
            let di = dst_row + dx * 4;
            out[di] = bgra[si];
            out[di + 1] = bgra[si + 1];
            out[di + 2] = bgra[si + 2];
            out[di + 3] = 255;
        }
    }
    ImageBuf {
        width: dst_w,
        height: dst_h,
        bgra: out,
    }
}

#[inline]
fn rgb_sad(a: [u8; 3], b: [u8; 3]) -> u32 {
    a[0].abs_diff(b[0]) as u32 + a[1].abs_diff(b[1]) as u32 + a[2].abs_diff(b[2]) as u32
}

#[inline]
fn rgb_max_diff(a: [u8; 3], b: [u8; 3]) -> u8 {
    a[0].abs_diff(b[0])
        .max(a[1].abs_diff(b[1]))
        .max(a[2].abs_diff(b[2]))
}

/// Fast visual equality check between two arbitrary frames (used by scroll settle detection).
pub fn frames_nearly_equal(a: &ImageBuf, b: &ImageBuf) -> bool {
    if a.width != b.width || a.height != b.height {
        return false;
    }
    let sa = SampledFrame::from_image(a);
    let sb = SampledFrame::from_image(b);
    frames_effectively_equal(&sa, &sb)
}

/// Checks if two frames are visually identical (ignoring single-pixel cursor blinks/noise
/// while still catching small scrolls on sparse/mostly-white pages).
fn frames_effectively_equal(a: &SampledFrame, b: &SampledFrame) -> bool {
    let h = a.height.min(b.height);
    let cols = a.cols.min(b.cols);
    if h == 0 || cols == 0 {
        return true;
    }
    let step_y = (h / 64).max(1);
    let mut sum = 0u64;
    let mut changed = 0u32;
    let mut total = 0u32;
    let mut y = 0;
    while y < h {
        let ra = a.row(y);
        let rb = b.row(y);
        for c in 0..cols {
            let d = rgb_sad(ra[c], rb[c]);
            sum += d as u64;
            if rgb_max_diff(ra[c], rb[c]) >= 6 {
                changed += 1;
            }
            total += 1;
        }
        y += step_y;
    }
    if total == 0 {
        return true;
    }
    let mean_per_ch = sum as f32 / (total as f32 * 3.0);
    let changed_ratio = changed as f32 / total as f32;
    mean_per_ch < 0.25 && changed_ratio < 0.0025
}

/// Estimates vertical scroll displacement `dy` (pixels) such that `prev[y + dy] ≈ next[y]`.
/// Positive `dy` = scrolled downward; negative `dy` = scrolled upward.
fn estimate_vertical_shift(
    prev_img: &ImageBuf,
    next_img: &ImageBuf,
    prev_s: &SampledFrame,
    next_s: &SampledFrame,
    last_dy: i32,
) -> Option<VerifiedShift> {
    let h = prev_s.height;
    let min_overlap = (h / 6).max(24).min(h.saturating_sub(1));
    let max_dy = h.saturating_sub(min_overlap).min((h * 82) / 100);
    if max_dy == 0 {
        return None;
    }

    // Stage 1: Fast multi-lane vertical gradient patch voting (sub-millisecond, immune to
    // static sidebars/headers/footers and blank white margins).
    let mut candidates = propose_by_lane_patch_voting(prev_s, next_s, max_dy);

    // Try verifying Stage 1 candidates immediately; if a strong match is found, skip Stage 2.
    let mut best = verify_candidates(prev_img, next_img, &candidates, min_overlap, last_dy);

    // Stage 2: Active-column 1D profile search fallback (handles heavy ClearType/subpixel
    // antialiasing or smooth-scroll filtering where exact/quantized hashes miss).
    if best.is_none() || best.as_ref().is_some_and(|v| v.aligned_err > 5.0) {
        let fallback = propose_by_active_profile(prev_s, next_s, max_dy, min_overlap);
        for dy in fallback {
            if !candidates.contains(&dy) {
                candidates.push(dy);
            }
        }
        if let Some(alt) = verify_candidates(prev_img, next_img, &candidates, min_overlap, last_dy)
        {
            best = match best {
                Some(cur) if cur.aligned_err <= alt.aligned_err => Some(cur),
                _ => Some(alt),
            };
        }
    }

    let winner = best?;
    // Fine ±2px integer refinement on dense native pixels to guarantee 1-pixel seam accuracy.
    let refined = refine_shift_native(prev_img, next_img, winner, max_dy as i32, min_overlap);
    Some(refined)
}

/// Computes exact and quantized 2-row vertical gradient hashes for one column lane.
/// Returns `(exact_hash, quant_hash, has_texture)`.
#[inline]
fn lane_row_gradient_hash(
    frame: &SampledFrame,
    y: usize,
    c0: usize,
    c1: usize,
) -> (u64, u64, bool) {
    let r0 = frame.row(y);
    let r2 = frame.row(y + 2);
    let step = if c1 - c0 > 10 { 2 } else { 1 };
    let mut h_exact = 0xcbf2_9ce4_8422_2325_u64;
    let mut h_quant = 0xcbf2_9ce4_8422_2325_u64;
    let mut energy = 0u32;
    let mut count = 0u32;
    let mut c = c0;
    while c < c1 {
        let dr = r2[c][0] as i16 - r0[c][0] as i16;
        let dg = r2[c][1] as i16 - r0[c][1] as i16;
        let db = r2[c][2] as i16 - r0[c][2] as i16;
        energy += (dr.unsigned_abs() + dg.unsigned_abs() + db.unsigned_abs()) as u32;
        let e_pack = ((dr as u16) as u64)
            | (((dg as u16) as u64) << 16)
            | (((db as u16) as u64) << 32);
        h_exact = (h_exact ^ e_pack).wrapping_mul(0x100_0000_01b3);

        // Quantize by 8 with rounding so ±3 ClearType/subpixel jitter hashes identically.
        let qr = ((dr + 4) >> 3) as u16 as u64;
        let qg = ((dg + 4) >> 3) as u16 as u64;
        let qb = ((db + 4) >> 3) as u16 as u64;
        let q_pack = qr | (qg << 16) | (qb << 32);
        h_quant = (h_quant ^ q_pack).wrapping_mul(0x100_0000_01b3);

        count += 1;
        c += step;
    }
    // Require meaningful vertical contrast so uniform/blank regions never cast bogus votes.
    let textured = count > 0 && energy >= count * 18;
    (h_exact, h_quant, textured)
}

#[inline]
fn combine_patch_hashes(rows: [u64; 4]) -> u64 {
    rows.into_iter().fold(0u64, |acc, r| {
        acc.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ r
    })
}

/// Multi-lane patch signature voting over both positive (downward) and negative (upward) shifts.
fn propose_by_lane_patch_voting(
    prev: &SampledFrame,
    next: &SampledFrame,
    max_dy: usize,
) -> Vec<i32> {
    let h = prev.height;
    if h < 8 {
        return Vec::new();
    }
    let patch_rows = h - 5;
    let lanes = VOTE_LANES.min(prev.cols).max(1);
    let mut votes = vec![0.0f32; max_dy * 2 + 1];
    let vote_stride = (patch_rows / 80).max(1);

    let mut ref_exact_row = vec![0u64; h - 2];
    let mut ref_quant_row = vec![0u64; h - 2];
    let mut ref_tex_row = vec![false; h - 2];
    let mut inc_exact_row = vec![0u64; h - 2];
    let mut inc_quant_row = vec![0u64; h - 2];
    let mut inc_tex_row = vec![false; h - 2];

    let mut exact_table: Vec<(u64, u32)> = Vec::with_capacity(patch_rows);
    let mut quant_table: Vec<(u64, u32)> = Vec::with_capacity(patch_rows);

    for lane in 0..lanes {
        let c0 = (lane * prev.cols) / lanes;
        let c1 = ((lane + 1) * prev.cols) / lanes;
        if c1 <= c0 {
            continue;
        }
        for y in 0..h - 2 {
            let (e, q, t) = lane_row_gradient_hash(prev, y, c0, c1);
            ref_exact_row[y] = e;
            ref_quant_row[y] = q;
            ref_tex_row[y] = t;
            let (ie, iq, it) = lane_row_gradient_hash(next, y, c0, c1);
            inc_exact_row[y] = ie;
            inc_quant_row[y] = iq;
            inc_tex_row[y] = it;
        }

        exact_table.clear();
        quant_table.clear();
        for y in 0..patch_rows {
            let tex_cnt = (ref_tex_row[y] as u8)
                + (ref_tex_row[y + 1] as u8)
                + (ref_tex_row[y + 2] as u8)
                + (ref_tex_row[y + 3] as u8);
            if tex_cnt < 2 {
                continue;
            }
            let esig = combine_patch_hashes([
                ref_exact_row[y],
                ref_exact_row[y + 1],
                ref_exact_row[y + 2],
                ref_exact_row[y + 3],
            ]);
            let qsig = combine_patch_hashes([
                ref_quant_row[y],
                ref_quant_row[y + 1],
                ref_quant_row[y + 2],
                ref_quant_row[y + 3],
            ]);
            exact_table.push((esig, y as u32));
            quant_table.push((qsig, y as u32));
        }
        if exact_table.is_empty() {
            continue;
        }
        exact_table.sort_unstable();
        quant_table.sort_unstable();

        let mut cast_votes = |table: &[(u64, u32)], sig: u64, inc_y: usize, weight_scale: f32| {
            let lo = table.partition_point(|&(s, _)| s < sig);
            if lo >= table.len() || table[lo].0 != sig {
                return;
            }
            let mut hi = lo + 1;
            while hi < table.len() && table[hi].0 == sig {
                hi += 1;
            }
            let count = hi - lo;
            if count > 16 {
                return;
            }
            let w = weight_scale / count as f32;
            for &(_, ref_y) in &table[lo..hi] {
                let dy = ref_y as i32 - inc_y as i32;
                if dy != 0 && dy.unsigned_abs() as usize <= max_dy {
                    votes[(dy + max_dy as i32) as usize] += w;
                }
            }
        };

        let mut y = 0;
        while y < patch_rows {
            let tex_cnt = (inc_tex_row[y] as u8)
                + (inc_tex_row[y + 1] as u8)
                + (inc_tex_row[y + 2] as u8)
                + (inc_tex_row[y + 3] as u8);
            if tex_cnt >= 2 {
                let esig = combine_patch_hashes([
                    inc_exact_row[y],
                    inc_exact_row[y + 1],
                    inc_exact_row[y + 2],
                    inc_exact_row[y + 3],
                ]);
                let qsig = combine_patch_hashes([
                    inc_quant_row[y],
                    inc_quant_row[y + 1],
                    inc_quant_row[y + 2],
                    inc_quant_row[y + 3],
                ]);
                cast_votes(&exact_table, esig, y, 2.0);
                cast_votes(&quant_table, qsig, y, 1.0);
            }
            y += vote_stride;
        }
    }

    // Aggregate neighborhood (±1px) votes so ±1px jitter accumulates cleanly into peaks.
    let mut ranked: Vec<(i32, f32)> = Vec::new();
    for idx in 0..votes.len() {
        let dy = idx as i32 - max_dy as i32;
        if dy == 0 {
            continue;
        }
        let mut score = votes[idx];
        if idx > 0 {
            score += votes[idx - 1] * 0.5;
        }
        if idx + 1 < votes.len() {
            score += votes[idx + 1] * 0.5;
        }
        if score >= 1.5 {
            ranked.push((dy, score));
        }
    }
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.abs().cmp(&b.0.abs())));

    let mut out = Vec::with_capacity(10);
    for (dy, _) in ranked {
        if out.len() >= 10 {
            break;
        }
        if out.iter().all(|&existing: &i32| (existing - dy).abs() > 2) {
            out.push(dy);
        }
    }
    out
}

/// Identifies sampled columns that actually changed between `prev` and `next` at `dy = 0`,
/// automatically excluding static left/right sidebars and fixed vertical chrome.
fn detect_active_columns(prev: &SampledFrame, next: &SampledFrame) -> Vec<usize> {
    let h = prev.height;
    let cols = prev.cols;
    let step_y = (h / 48).max(1);
    let mut col_diff = vec![0.0f32; cols];
    let mut rows_sampled = 0u32;
    let mut y = 0;
    while y < h {
        let rp = prev.row(y);
        let rn = next.row(y);
        for c in 0..cols {
            col_diff[c] += rgb_sad(rp[c], rn[c]) as f32 / 3.0;
        }
        rows_sampled += 1;
        y += step_y;
    }
    let denom = rows_sampled.max(1) as f32;
    let mut active: Vec<usize> = (0..cols)
        .filter(|&c| col_diff[c] / denom >= 1.8)
        .collect();
    if active.len() < 4 {
        // Fallback when change is very sparse: keep columns with any non-zero change, or all.
        active = (0..cols)
            .filter(|&c| col_diff[c] / denom >= 0.3)
            .collect();
    }
    if active.len() < 4 {
        let usable = if cols > 12 { cols - 2 } else { cols };
        active = (0..usable).collect();
    }
    active
}

/// Active-column 1D multi-bin profile coarse-to-fine search fallback.
fn propose_by_active_profile(
    prev: &SampledFrame,
    next: &SampledFrame,
    max_dy: usize,
    min_overlap: usize,
) -> Vec<i32> {
    let h = prev.height;
    let active_cols = detect_active_columns(prev, next);
    let bins = PROFILE_BINS.min(active_cols.len()).max(1);

    let build_profiles = |f: &SampledFrame| -> Vec<[u8; PROFILE_BINS]> {
        let mut out = vec![[0u8; PROFILE_BINS]; h];
        for y in 0..h {
            let row = f.row(y);
            for b in 0..bins {
                let c0 = (b * active_cols.len()) / bins;
                let c1 = ((b + 1) * active_cols.len()) / bins;
                let mut sum = 0u32;
                let cnt = (c1 - c0).max(1) as u32;
                for &col in &active_cols[c0..c1] {
                    let p = row[col];
                    sum += (p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000;
                }
                out[y][b] = (sum / cnt) as u8;
            }
        }
        out
    };

    let p_prof = build_profiles(prev);
    let n_prof = build_profiles(next);

    // Bracket vertical span where rows actually changed (excludes sticky header/footer).
    let mut y_lo = 0usize;
    let mut y_hi = h;
    let row_prof_diff = |y: usize| -> u32 {
        let mut s = 0u32;
        for b in 0..bins {
            s += p_prof[y][b].abs_diff(n_prof[y][b]) as u32;
        }
        s
    };
    while y_lo + min_overlap < h && row_prof_diff(y_lo) < (bins as u32) * 2 {
        y_lo += 1;
    }
    while y_hi > y_lo + min_overlap && row_prof_diff(y_hi - 1) < (bins as u32) * 2 {
        y_hi -= 1;
    }
    if y_hi.saturating_sub(y_lo) < min_overlap {
        y_lo = 0;
        y_hi = h;
    }

    let score_dy = |dy: i32| -> f32 {
        let (ov_lo, ov_hi) = if dy > 0 {
            let d = dy as usize;
            (y_lo, y_hi.min(h.saturating_sub(d)))
        } else {
            let d = (-dy) as usize;
            (y_lo.max(d), y_hi)
        };
        if ov_hi <= ov_lo + 16 {
            return f32::MAX;
        }
        let span = ov_hi - ov_lo;
        let sample_n = 28usize.min(span);
        let mut sum = 0u32;
        let mut grad_sum = 0u32;
        for i in 0..sample_n {
            let ny = ov_lo + (i * (span - 1)) / sample_n.saturating_sub(1).max(1);
            let py = (ny as i32 + dy) as usize;
            for b in 0..bins {
                sum += p_prof[py][b].abs_diff(n_prof[ny][b]) as u32;
            }
            if ny + 2 < h && py + 2 < h {
                for b in 0..bins {
                    let gp = p_prof[py + 2][b] as i16 - p_prof[py][b] as i16;
                    let gn = n_prof[ny + 2][b] as i16 - n_prof[ny][b] as i16;
                    grad_sum += gp.abs_diff(gn) as u32;
                }
            }
        }
        (sum as f32 + grad_sum as f32 * 0.5) / (sample_n * bins) as f32
    };

    let coarse_step = if max_dy > 320 { 2 } else { 1 };
    let mut coarse: Vec<(i32, f32)> = Vec::new();
    let mut d = -(max_dy as i32);
    while d <= max_dy as i32 {
        if d != 0 {
            let s = score_dy(d);
            if s < f32::MAX {
                coarse.push((d, s));
            }
        }
        d += coarse_step as i32;
    }
    coarse.sort_by(|a, b| a.1.total_cmp(&b.1));

    let mut out = Vec::with_capacity(8);
    for (cand, _) in coarse {
        if out.len() >= 8 {
            break;
        }
        if out.iter().any(|&e: &i32| (e - cand).abs() <= 3) {
            continue;
        }
        let mut best_d = cand;
        let mut best_s = score_dy(cand);
        for dd in (cand - 2).max(-(max_dy as i32))..=(cand + 2).min(max_dy as i32) {
            if dd == 0 {
                continue;
            }
            let s = score_dy(dd);
            if s < best_s {
                best_s = s;
                best_d = dd;
            }
        }
        if !out.contains(&best_d) {
            out.push(best_d);
        }
    }
    out
}

#[inline]
fn bgra_pixel(img: &ImageBuf, x: usize, y: usize) -> [u8; 3] {
    let idx = (y * img.width as usize + x) * 4;
    [img.bgra[idx + 2], img.bgra[idx + 1], img.bgra[idx]]
}

#[inline]
fn native_gradient(img: &ImageBuf, x: usize, y: usize) -> u32 {
    let left = bgra_pixel(img, x - 1, y);
    let right = bgra_pixel(img, x + 1, y);
    let up = bgra_pixel(img, x, y - 1);
    let down = bgra_pixel(img, x, y + 1);
    rgb_sad(left, right) + rgb_sad(up, down)
}

/// Phase-varied native verification column index to defeat periodic grid aliasing.
#[inline]
fn verify_col(y: usize, ix: usize, sample_cols: usize, width: usize) -> usize {
    let usable = width.saturating_sub(2).max(1);
    if usable <= sample_cols {
        return 1 + ix.min(usable - 1);
    }
    let phase = ((y as u32).wrapping_mul(0x9e37_79b9) ^ (ix as u32).wrapping_mul(0x85eb_ca6b)) >> 24;
    let pos = ((ix as u64 * 256 + phase as u64) * usable as u64) / (sample_cols as u64 * 256);
    1 + (pos as usize).min(usable - 1)
}

/// Independently verifies candidate shift `dy` on native full-resolution pixels using an
/// 8×8 spatial block grid gated strictly on *textured, moving* blocks.
fn verify_shift_native(
    prev: &ImageBuf,
    next: &ImageBuf,
    dy: i32,
    min_overlap: usize,
) -> Option<VerifiedShift> {
    let w = next.width as usize;
    let h = next.height as usize;
    if dy == 0 || w < 4 || h < 8 {
        return None;
    }

    let (y_lo, y_hi) = if dy > 0 {
        let d = dy as usize;
        if h <= d + min_overlap {
            return None;
        }
        (1usize, h - d - 1)
    } else {
        let d = (-dy) as usize;
        if h <= d + min_overlap {
            return None;
        }
        (d + 1, h - 1)
    };
    let ov_h = y_hi.saturating_sub(y_lo);
    if ov_h < 8 {
        return None;
    }

    let sample_rows = 96usize.min(ov_h).max(1);
    let sample_cols = 96usize.min(w.saturating_sub(2)).max(1);

    let mut block_zero = [0.0f32; VERIFY_GRID_X * VERIFY_GRID_Y];
    let mut block_cand = [0.0f32; VERIFY_GRID_X * VERIFY_GRID_Y];
    let mut block_cnt = [0u32; VERIFY_GRID_X * VERIFY_GRID_Y];

    for ir in 0..sample_rows {
        let y = y_lo + (ir * (ov_h - 1)) / sample_rows.saturating_sub(1).max(1);
        let py = (y as i32 + dy) as usize;
        if py == 0 || py + 1 >= h {
            continue;
        }
        let by = ((y - y_lo) * VERIFY_GRID_Y) / ov_h;
        for ic in 0..sample_cols {
            let x = verify_col(y, ic, sample_cols, w);
            let g_inc = native_gradient(next, x, y);
            let g_ref = native_gradient(prev, x, py);
            let g_zero = native_gradient(prev, x, y);
            // Texture gate: ignore flat background pixels so sparse/wide white pages
            // cannot produce low-error false matches.
            if g_inc.max(g_ref).max(g_zero) < 36 {
                continue;
            }
            let p_inc = bgra_pixel(next, x, y);
            let p_ref_z = bgra_pixel(prev, x, y);
            let p_ref_s = bgra_pixel(prev, x, py);

            let z_err = (rgb_sad(p_ref_z, p_inc) as f32 / 3.0).min(90.0);
            let c_err = (rgb_sad(p_ref_s, p_inc) as f32 / 3.0).min(90.0);
            let bx = (x * VERIFY_GRID_X) / w;
            let bi = by * VERIFY_GRID_X + bx;
            block_zero[bi] += z_err;
            block_cand[bi] += c_err;
            block_cnt[bi] += 1;
        }
    }

    // Retain only blocks that actually *moved* between frames (zero_mean >= 3.0).
    // Static sidebars, sticky headers/footers, and fixed panels automatically drop out!
    let mut moving: Vec<(f32, f32, u32)> = Vec::new();
    let mut total_moving_samples = 0u32;
    for bi in 0..(VERIFY_GRID_X * VERIFY_GRID_Y) {
        let cnt = block_cnt[bi];
        if cnt < 3 {
            continue;
        }
        let z_mean = block_zero[bi] / cnt as f32;
        if z_mean < 3.0 {
            continue;
        }
        let c_mean = block_cand[bi] / cnt as f32;
        moving.push((c_mean, z_mean, cnt));
        total_moving_samples += cnt;
    }

    let min_samples = if w * h < 80_000 { 12 } else { 20 };
    let min_blocks = if w * h < 80_000 { 1 } else { 2 };
    if moving.len() < min_blocks || total_moving_samples < 12 {
        return None;
    }

    // Sort by candidate error ascending and evaluate trimmed 75% (tolerates local
    // animations, blinking carets, floating widgets, or partial-sticky edge blocks).
    moving.sort_by(|a, b| a.0.total_cmp(&b.0));
    let keep = (moving.len() * 3).div_ceil(4).max(1);
    let mut w_cand = 0.0f32;
    let mut w_zero = 0.0f32;
    let mut w_cnt = 0.0f32;
    for &(c_mean, z_mean, cnt) in &moving[..keep] {
        let wt = (cnt as f32).min(24.0);
        w_cand += c_mean * wt;
        w_zero += z_mean * wt;
        w_cnt += wt;
    }
    let aligned_err = w_cand / w_cnt.max(1.0);
    let zero_err = w_zero / w_cnt.max(1.0);
    let residual_gain = ((zero_err - aligned_err) / zero_err.max(1e-3)).clamp(0.0, 1.0);

    let agreeing = moving
        .iter()
        .filter(|&&(c_mean, z_mean, _)| c_mean <= 14.0 && c_mean <= z_mean * 0.62)
        .count();
    let agree_ratio = agreeing as f32 / moving.len() as f32;

    // Ultra-sparse pages (12..min_samples textured hits) require extra-sharp alignment & gain.
    let passes = if total_moving_samples < min_samples {
        aligned_err <= 4.5 && residual_gain >= 0.70 && agree_ratio >= 0.75
    } else {
        aligned_err <= 11.5 && residual_gain >= 0.45 && agree_ratio >= 0.50
    };

    if passes {
        Some(VerifiedShift {
            dy,
            aligned_err,
            zero_err,
            residual_gain,
            agree_ratio,
            moving_blocks: moving.len(),
            moving_samples: total_moving_samples,
        })
    } else {
        None
    }
}

fn verify_candidates(
    prev: &ImageBuf,
    next: &ImageBuf,
    candidates: &[i32],
    min_overlap: usize,
    last_dy: i32,
) -> Option<VerifiedShift> {
    let mut verified: Vec<VerifiedShift> = candidates
        .iter()
        .filter_map(|&dy| verify_shift_native(prev, next, dy, min_overlap))
        .collect();
    if verified.is_empty() {
        return None;
    }

    // Choose the lowest-error verified candidate, breaking near-ties on periodic/repeating
    // layouts toward consistent direction & larger verified overlap.
    verified.sort_by(|a, b| {
        let diff = (a.aligned_err - b.aligned_err).abs();
        if diff > 1.2 {
            return a.aligned_err.total_cmp(&b.aligned_err);
        }
        // Near-tie (e.g., repeating list/table rows): prefer higher block agreement,
        // consistent scroll direction, and closer-to-previous step.
        let a_dir = if last_dy != 0 {
            (a.dy.signum() == last_dy.signum()) as u8
        } else {
            (a.dy > 0) as u8
        };
        let b_dir = if last_dy != 0 {
            (b.dy.signum() == last_dy.signum()) as u8
        } else {
            (b.dy > 0) as u8
        };
        b_dir
            .cmp(&a_dir)
            .then_with(|| b.agree_ratio.total_cmp(&a.agree_ratio))
            .then_with(|| b.moving_samples.cmp(&a.moving_samples))
            .then_with(|| {
                if last_dy != 0 {
                    (a.dy - last_dy).abs().cmp(&(b.dy - last_dy).abs())
                } else {
                    a.dy.abs().cmp(&b.dy.abs())
                }
            })
            .then_with(|| a.aligned_err.total_cmp(&b.aligned_err))
    });
    Some(verified[0])
}

/// Refines a verified shift within ±2 pixels on dense native textured pixels (using both
/// RGB intensity and local gradient agreement) for pixel-exact seam placement.
fn refine_shift_native(
    prev: &ImageBuf,
    next: &ImageBuf,
    initial: VerifiedShift,
    max_dy: i32,
    min_overlap: usize,
) -> VerifiedShift {
    let mut best = initial;
    let lo = (initial.dy - 2).max(-max_dy);
    let hi = (initial.dy + 2).min(max_dy);

    let w = next.width as usize;
    let h = next.height as usize;

    let dense_score = |dy: i32| -> Option<f32> {
        if dy == 0 {
            return None;
        }
        let (y_lo, y_hi) = if dy > 0 {
            let d = dy as usize;
            if h <= d + min_overlap {
                return None;
            }
            (2usize, h - d - 2)
        } else {
            let d = (-dy) as usize;
            if h <= d + min_overlap {
                return None;
            }
            (d + 2, h - 2)
        };
        let ov_h = y_hi.saturating_sub(y_lo);
        if ov_h < 6 {
            return None;
        }
        let rows = 64usize.min(ov_h).max(1);
        let cols = 80usize.min(w.saturating_sub(4)).max(1);
        let mut errs = Vec::with_capacity(rows);
        for ir in 0..rows {
            let y = y_lo + (ir * (ov_h - 1)) / rows.saturating_sub(1).max(1);
            let py = (y as i32 + dy) as usize;
            let mut row_err = 0.0f32;
            let mut row_zero = 0.0f32;
            let mut row_n = 0u32;
            for ic in 0..cols {
                let x = 2 + (ic * (w - 4)) / cols;
                let g_inc = native_gradient(next, x, y);
                let g_ref = native_gradient(prev, x, py);
                if g_inc.max(g_ref) < 36 {
                    continue;
                }
                let p_inc = bgra_pixel(next, x, y);
                let p_ref = bgra_pixel(prev, x, py);
                let p_zero = bgra_pixel(prev, x, y);
                let z = (rgb_sad(p_zero, p_inc) as f32 / 3.0).min(90.0);
                let c = (rgb_sad(p_ref, p_inc) as f32 / 3.0).min(90.0);
                let g_diff = (g_ref.abs_diff(g_inc) as f32 / 6.0).min(45.0);
                row_zero += z;
                row_err += c + g_diff * 0.35;
                row_n += 1;
            }
            if row_n >= 3 && row_zero / row_n as f32 >= 3.0 {
                errs.push(row_err / row_n as f32);
            }
        }
        if errs.len() < 2 {
            return None;
        }
        errs.sort_by(|a, b| a.total_cmp(b));
        let keep = (errs.len() * 3).div_ceil(4).max(1);
        Some(errs[..keep].iter().sum::<f32>() / keep as f32)
    };

    let mut best_dense = dense_score(initial.dy).unwrap_or(f32::MAX);
    for dy in lo..=hi {
        if dy == initial.dy || dy == 0 {
            continue;
        }
        if let Some(ds) = dense_score(dy) {
            if ds + 0.05 < best_dense {
                if let Some(v) = verify_shift_native(prev, next, dy, min_overlap) {
                    best_dense = ds;
                    best = v;
                }
            }
        }
    }
    best
}

/// Detects sticky top header and sticky bottom footer heights *after* verifying downward
/// scroll `dy > 0`, evaluating rows strictly on the actively scrolling horizontal columns
/// so static sidebars never pollute sticky-band detection and blank white margins are
/// never misclassified as sticky chrome.
fn detect_sticky_bands_for_shift(
    prev: &SampledFrame,
    next: &SampledFrame,
    dy: usize,
) -> (u32, u32) {
    let h = prev.height;
    if h < 48 || dy == 0 || dy >= h {
        return (0, 0);
    }
    let active_cols = detect_active_columns(prev, next);
    if active_cols.is_empty() {
        return (0, 0);
    }

    let row_metrics = |y: usize| -> (f32, Option<f32>, f32) {
        let rp_z = prev.row(y);
        let rn = next.row(y);
        let mut z_sum = 0u32;
        let mut s_sum = 0u32;
        let mut h_tex = 0u32;
        let has_shifted = y + dy < h;
        let rp_s = if has_shifted { Some(prev.row(y + dy)) } else { None };
        let mut prev_px = rn[active_cols[0]];
        for &c in &active_cols {
            let pn = rn[c];
            z_sum += rgb_sad(rp_z[c], pn);
            if let Some(rs) = rp_s {
                s_sum += rgb_sad(rs[c], pn);
            }
            h_tex += rgb_sad(prev_px, pn);
            prev_px = pn;
        }
        let denom = (active_cols.len() * 3) as f32;
        let z_err = z_sum as f32 / denom;
        let s_err = has_shifted.then(|| s_sum as f32 / denom);
        let tex = h_tex as f32 / denom;
        (z_err, s_err, tex)
    };

    // Also measure row-to-row vertical edge in `next` (catches solid colored sticky bars
    // separated from the body by a horizontal border line).
    let row_vertical_edge = |y: usize| -> f32 {
        if y == 0 || y >= h {
            return 0.0;
        }
        let r0 = next.row(y - 1);
        let r1 = next.row(y);
        let mut sum = 0u32;
        for &c in &active_cols {
            sum += rgb_sad(r0[c], r1[c]);
        }
        sum as f32 / (active_cols.len() * 3) as f32
    };

    // --- 1. Sticky top header ---
    let max_top = ((h * 38) / 100).min(h.saturating_sub(dy + 16));
    let mut last_proven_sticky_top: Option<usize> = None;
    let mut moving_run = 0usize;
    for y in 0..max_top {
        let (z_err, s_err_opt, tex) = row_metrics(y);
        let v_edge = row_vertical_edge(y);
        let has_struct = tex >= 2.2 || v_edge >= 4.0;
        let Some(s_err) = s_err_opt else {
            break;
        };
        let is_sticky = has_struct && z_err <= 3.5 && s_err >= z_err + 5.0;
        let is_moving = has_struct && s_err <= 5.0 && z_err >= s_err + 5.0;
        if is_sticky {
            last_proven_sticky_top = Some(y);
            moving_run = 0;
        } else if is_moving {
            moving_run += 1;
            if moving_run >= 4 {
                break;
            }
        }
    }
    let mut sticky_top = match last_proven_sticky_top {
        Some(mut end_y) => {
            // Include immediate stationary border/padding rows (up to 6px) directly below
            // the last proven sticky row so a navbar's bottom divider isn't sliced in half.
            let limit = (end_y + 7).min(max_top);
            while end_y + 1 < limit {
                let (z_err, s_err_opt, _) = row_metrics(end_y + 1);
                let clearly_moving = s_err_opt
                    .map(|s| s <= 4.5 && z_err >= s + 4.0)
                    .unwrap_or(false);
                if z_err <= 2.5 && !clearly_moving {
                    end_y += 1;
                } else {
                    break;
                }
            }
            end_y + 1
        }
        None => 0,
    };
    if sticky_top < 4 {
        sticky_top = 0;
    }

    // --- 2. Sticky bottom footer ---
    let max_bot = ((h * 32) / 100).min(h.saturating_sub(sticky_top + 24));
    let mut first_proven_sticky_bot: Option<usize> = None;
    let mut bot_stationary_end = h; // highest contiguous stationary row near bottom
    let mut bot_moving_run = 0usize;
    let mut bot_has_texture_or_edge = false;

    for step in 0..max_bot {
        let y = h - 1 - step;
        let (z_err, s_err_opt, tex) = row_metrics(y);
        let v_edge = if y > 0 { row_vertical_edge(y) } else { 0.0 };
        let has_struct = tex >= 2.2 || v_edge >= 4.0;
        let better_shifted = s_err_opt
            .map(|s| has_struct && s <= 5.0 && z_err >= s + 4.5)
            .unwrap_or(false);

        if z_err <= 3.0 && !better_shifted {
            if has_struct {
                // Only treat textured/bordered rows as sticky footer evidence;
                // pure flat white margins at page bottom have `has_struct == false`.
                let shifted_disagrees = s_err_opt.map(|s| s >= z_err + 4.5).unwrap_or(true);
                if shifted_disagrees {
                    bot_has_texture_or_edge = true;
                    first_proven_sticky_bot = Some(y);
                }
            }
            if bot_moving_run == 0 {
                bot_stationary_end = y;
            }
        } else {
            bot_moving_run += 1;
            if bot_moving_run >= 4 {
                break;
            }
        }
    }

    let mut sticky_bottom = if bot_has_texture_or_edge {
        if let Some(top_y) = first_proven_sticky_bot {
            // Allow including up to 6px of stationary footer top border/padding right above
            // the highest textured footer row (bounded by `bot_stationary_end`).
            let y_start = top_y.saturating_sub(6).max(bot_stationary_end);
            h.saturating_sub(y_start)
        } else {
            0
        }
    } else {
        0
    };
    if sticky_bottom < 4 {
        sticky_bottom = 0;
    }

    if sticky_top + sticky_bottom > (h * 55) / 100 {
        return (0, 0);
    }
    (sticky_top as u32, sticky_bottom as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_synthetic_doc(width: u32, doc_h: u32) -> ImageBuf {
        let mut bgra = vec![0u8; (width * doc_h * 4) as usize];
        for y in 0..doc_h {
            let band = y / 18;
            let bar_w = 20 + ((band * 37) % (width.saturating_sub(40).max(1)));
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

    /// Simulates a wide webpage (e.g. blog/chat/article) with 80%+ white background and a
    /// narrow centered text column (thin high-contrast glyphs).
    fn make_sparse_text_doc(width: u32, doc_h: u32) -> ImageBuf {
        let mut bgra = vec![255u8; (width * doc_h * 4) as usize];
        let col_x0 = width / 3;
        let col_w = width / 3;
        for line in 0..(doc_h / 24) {
            let y0 = line * 24 + 6;
            let line_len = (col_w / 3) + ((line * 73 + 19) % (col_w * 2 / 3).max(1));
            for dy in 0..10 {
                let y = y0 + dy;
                if y >= doc_h {
                    break;
                }
                for dx in 0..line_len {
                    let x = col_x0 + dx;
                    // Pseudo-glyph bit pattern varying uniquely per line and column.
                    let hash = (line.wrapping_mul(2654435761)
                        ^ (dx / 3).wrapping_mul(2246822519)
                        ^ dy.wrapping_mul(3266489917))
                        >> 24;
                    if hash % 3 == 0 {
                        let idx = ((y * width + x) * 4) as usize;
                        bgra[idx] = 35;
                        bgra[idx + 1] = 35;
                        bgra[idx + 2] = 40;
                        bgra[idx + 3] = 255;
                    }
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
        let doc = make_synthetic_doc(320, 900);
        let header = make_synthetic_doc(320, 44);
        let footer = make_synthetic_doc(320, 36);
        let compose = |offset_y: u32| -> ImageBuf {
            let mut bgra = Vec::with_capacity(320 * 360 * 4);
            bgra.extend_from_slice(&header.bgra);
            let body = doc.crop(0, offset_y, 320, 280);
            bgra.extend_from_slice(&body.bgra);
            bgra.extend_from_slice(&footer.bgra);
            ImageBuf {
                width: 320,
                height: 360,
                bgra,
            }
        };

        let mut st = StitchState::new(compose(0));
        assert_eq!(st.push_frame(compose(72)), StitchOutcome::Appended(72));
        assert_eq!(st.push_frame(compose(156)), StitchOutcome::Appended(84));
        assert_eq!(st.height, 360 + 156);
        let (top, bot) = st.sticky_bands();
        assert!(top >= 36 && top <= 52, "unexpected sticky_top={top}");
        assert!(bot >= 28 && bot <= 44, "unexpected sticky_bottom={bot}");
    }

    #[test]
    fn stitches_full_window_with_static_left_sidebar_and_sticky_bars() {
        // Mirrors the exact 1920x1020 full-window scenario: 300px static left sidebar,
        // 80px top chrome, 60px bottom input bar, and scrolling content on the right.
        let win_w = 640u32;
        let win_h = 400u32;
        let sidebar_w = 160u32;
        let top_h = 48u32;
        let bot_h = 40u32;
        let body_h = win_h - top_h - bot_h;

        let sidebar = make_synthetic_doc(sidebar_w, win_h);
        let top_bar = make_synthetic_doc(win_w, top_h);
        let bot_bar = make_synthetic_doc(win_w, bot_h);
        let content = make_synthetic_doc(win_w - sidebar_w, 1200);

        let compose = |offset_y: u32| -> ImageBuf {
            let mut bgra = vec![255u8; (win_w * win_h * 4) as usize];
            for y in 0..win_h {
                for x in 0..win_w {
                    let dst = ((y * win_w + x) * 4) as usize;
                    let src_px = if y < top_h {
                        let si = ((y * win_w + x) * 4) as usize;
                        &top_bar.bgra[si..si + 4]
                    } else if y >= win_h - bot_h {
                        let sy = y - (win_h - bot_h);
                        let si = ((sy * win_w + x) * 4) as usize;
                        &bot_bar.bgra[si..si + 4]
                    } else if x < sidebar_w {
                        let si = ((y * sidebar_w + x) * 4) as usize;
                        &sidebar.bgra[si..si + 4]
                    } else {
                        let sy = offset_y + (y - top_h);
                        let sx = x - sidebar_w;
                        let si = ((sy * (win_w - sidebar_w) + sx) * 4) as usize;
                        &content.bgra[si..si + 4]
                    };
                    bgra[dst..dst + 4].copy_from_slice(src_px);
                }
            }
            ImageBuf {
                width: win_w,
                height: win_h,
                bgra,
            }
        };

        let mut st = StitchState::new(compose(0));
        assert_eq!(st.push_frame(compose(110)), StitchOutcome::Appended(110));
        assert_eq!(st.push_frame(compose(245)), StitchOutcome::Appended(135));
        assert_eq!(st.push_frame(compose(410)), StitchOutcome::Appended(165));
        assert_eq!(st.height, win_h + 410);
        let _ = body_h;
    }

    #[test]
    fn handles_large_scroll_step_over_half_viewport() {
        let doc = make_synthetic_doc(400, 1400);
        let f0 = doc.crop(0, 0, 400, 320);
        let f1 = doc.crop(0, 210, 400, 320); // 65.6% jump (> 50%!)
        let f2 = doc.crop(0, 420, 400, 320);

        let mut st = StitchState::new(f0);
        assert_eq!(st.push_frame(f1), StitchOutcome::Appended(210));
        assert_eq!(st.push_frame(f2), StitchOutcome::Appended(210));
        assert_eq!(st.height, 320 + 420);
    }

    #[test]
    fn rejects_unrelated_jump_on_sparse_wide_page() {
        let doc = make_sparse_text_doc(960, 2000);
        let f0 = doc.crop(0, 0, 960, 400);
        let f_valid = doc.crop(0, 140, 960, 400);
        let f_no_overlap = doc.crop(0, 1200, 960, 400);

        let mut st = StitchState::new(f0);
        // Unrelated frame with zero overlap must be rejected even on an 85%-white page!
        assert_eq!(st.push_frame(f_no_overlap), StitchOutcome::NoMatch);
        assert_eq!(st.height, 400);
        // Valid scroll still matches accurately after NoMatch.
        assert_eq!(st.push_frame(f_valid), StitchOutcome::Appended(140));
        assert_eq!(st.height, 540);
    }

    #[test]
    fn ignores_stationary_local_animation_without_corrupting_sticky_state() {
        let doc = make_synthetic_doc(400, 1000);
        let f0 = doc.crop(0, 0, 400, 320);
        let mut f_blink = f0.clone();
        // Flip a 12x28px block in the middle (simulating a blinking cursor / loading icon).
        for y in 120..148 {
            for x in 180..192 {
                let idx = ((y * 400 + x) * 4) as usize;
                f_blink.bgra[idx] = 255 - f_blink.bgra[idx];
                f_blink.bgra[idx + 1] = 255 - f_blink.bgra[idx + 1];
                f_blink.bgra[idx + 2] = 255 - f_blink.bgra[idx + 2];
            }
        }
        let f1 = doc.crop(0, 96, 400, 320);

        let mut st = StitchState::new(f0);
        let out = st.push_frame(f_blink);
        assert!(
            matches!(out, StitchOutcome::Unchanged | StitchOutcome::NoMatch),
            "blinking cursor must not append fake rows, got {out:?}"
        );
        assert_eq!(st.height, 320);
        assert!(!st.sticky_detected, "sticky must not lock before real scroll");
        assert_eq!(st.push_frame(f1), StitchOutcome::Appended(96));
        assert_eq!(st.height, 416);
    }

    #[test]
    fn handles_upward_scroll_reversal_without_duplicating_content() {
        let doc = make_synthetic_doc(320, 1000);
        let f0 = doc.crop(0, 0, 320, 300);
        let f1 = doc.crop(0, 120, 320, 300);
        let f_back = doc.crop(0, 50, 320, 300); // scrolled UP 70px
        let f_down_partial = doc.crop(0, 100, 320, 300); // still <= max (120)
        let f_down_new = doc.crop(0, 210, 320, 300); // 90px past previous max (120)

        let mut st = StitchState::new(f0);
        assert_eq!(st.push_frame(f1), StitchOutcome::Appended(120));
        assert_eq!(st.height, 420);
        assert_eq!(st.push_frame(f_back), StitchOutcome::ScrolledBack);
        assert_eq!(st.height, 420);
        assert_eq!(st.push_frame(f_down_partial), StitchOutcome::Unchanged);
        assert_eq!(st.height, 420);
        assert_eq!(st.push_frame(f_down_new), StitchOutcome::Appended(90));
        assert_eq!(st.height, 510);
    }

    #[test]
    fn tolerates_subpixel_jitter_and_outlier_rows() {
        let doc = make_synthetic_doc(360, 900);
        let f0 = doc.crop(0, 0, 360, 300);
        let mut f1 = doc.crop(0, 88, 360, 300);
        // Add ±3 RGB antialiasing noise across the entire frame + corrupt 3 outlier rows.
        for y in 0..300u32 {
            for x in 0..360u32 {
                let idx = ((y * 360 + x) * 4) as usize;
                if y == 40 || y == 110 || y == 180 {
                    f1.bgra[idx] = 255 - f1.bgra[idx];
                    f1.bgra[idx + 1] = 255 - f1.bgra[idx + 1];
                    f1.bgra[idx + 2] = 255 - f1.bgra[idx + 2];
                } else {
                    let delta = ((x + y) % 5) as i16 - 2;
                    for c in 0..3 {
                        f1.bgra[idx + c] = (f1.bgra[idx + c] as i16 + delta).clamp(0, 255) as u8;
                    }
                }
            }
        }
        let mut st = StitchState::new(f0);
        assert_eq!(st.push_frame(f1), StitchOutcome::Appended(88));
        assert_eq!(st.height, 388);
    }

    #[test]
    fn preview_caps_height_for_ultra_tall_narrow_captures() {
        let bgra = vec![200u8; (200 * 24_000 * 4) as usize];
        let prev = build_preview(&bgra, 200, 24_000);
        assert!(prev.width > 0);
        assert!(prev.height <= MAX_PREVIEW_HEIGHT);
    }

    #[test]
    fn pixel_exact_seam_erases_bottom_shadow_above_sticky_footer() {
        let w = 320u32;
        let win_h = 360u32;
        let top_h = 40u32;
        let bot_h = 36u32;
        let body_h = win_h - top_h - bot_h;
        let doc = make_synthetic_doc(w, 900);
        let header = make_synthetic_doc(w, top_h);
        let footer = make_synthetic_doc(w, bot_h);

        let compose_with_shadow = |offset_y: u32| -> ImageBuf {
            let mut bgra = Vec::with_capacity((w * win_h * 4) as usize);
            bgra.extend_from_slice(&header.bgra);
            let mut body = doc.crop(0, offset_y, w, body_h).bgra;
            // Paint a 6px darkened drop-shadow just above the sticky footer in every frame.
            for y in (body_h - 6)..body_h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    body[i] = body[i].saturating_sub(45);
                    body[i + 1] = body[i + 1].saturating_sub(45);
                    body[i + 2] = body[i + 2].saturating_sub(45);
                }
            }
            bgra.extend_from_slice(&body);
            bgra.extend_from_slice(&footer.bgra);
            ImageBuf {
                width: w,
                height: win_h,
                bgra,
            }
        };

        let mut st = StitchState::new(compose_with_shadow(0));
        assert_eq!(
            st.push_frame(compose_with_shadow(90)),
            StitchOutcome::Appended(90)
        );
        assert_eq!(
            st.push_frame(compose_with_shadow(180)),
            StitchOutcome::Appended(90)
        );
        let out = st.to_image_buf();
        assert_eq!(out.height, win_h + 180);

        // Verify the old seam row (where Frame 0's bottom drop-shadow used to sit: y = top_h + body_h - 3)
        // matches the clean unshadowed document pixels, NOT the darkened drop-shadow!
        let old_shadow_y = top_h + body_h - 3;
        let doc_y = body_h - 3;
        let out_px = out.pixel_rgb(60, old_shadow_y as i32);
        let doc_px = doc.pixel_rgb(60, doc_y as i32);
        assert_eq!(
            out_px, doc_px,
            "seam compositing should erase previous frame's bottom-edge shadow"
        );
    }

    #[test]
    fn stitches_dark_mode_ide_with_static_sidebar_and_moving_scrollbar() {
        let win_w = 640u32;
        let win_h = 420u32;
        let sidebar_w = 150u32;
        let scrollbar_w = 16u32;
        let top_h = 44u32;
        let bot_h = 26u32;

        // Dark mode code editor content (#1E1E1E background with colorful syntax tokens).
        let code_w = win_w - sidebar_w - scrollbar_w;
        let code_h = 1400u32;
        let mut code = vec![30u8; (code_w * code_h * 4) as usize];
        for px in code.chunks_exact_mut(4) {
            px[3] = 255;
        }
        for line in 0..(code_h / 20) {
            let y0 = line * 20 + 4;
            let indent = ((line * 13) % 5) * 18 + 20;
            let len = 80 + ((line * 67 + 29) % (code_w - indent - 30).max(1));
            for dy in 0..11 {
                let y = y0 + dy;
                if y >= code_h {
                    break;
                }
                for dx in 0..len {
                    let x = indent + dx;
                    let h = (line.wrapping_mul(1664525)
                        ^ (dx / 2).wrapping_mul(22695477)
                        ^ dy.wrapping_mul(1103515245))
                        >> 24;
                    if h % 3 != 0 {
                        let i = ((y * code_w + x) * 4) as usize;
                        code[i] = 160 + ((line * 31) % 90) as u8;
                        code[i + 1] = 180 + ((line * 53) % 70) as u8;
                        code[i + 2] = 140 + ((line * 71) % 100) as u8;
                    }
                }
            }
        }
        let sidebar = make_synthetic_doc(sidebar_w, win_h);
        let top_bar = make_synthetic_doc(win_w, top_h);
        let bot_bar = make_synthetic_doc(win_w, bot_h);

        let compose = |offset_y: u32| -> ImageBuf {
            let mut bgra = vec![30u8; (win_w * win_h * 4) as usize];
            let thumb_y = top_h + (offset_y * (win_h - top_h - bot_h - 60)) / 900;
            for y in 0..win_h {
                for x in 0..win_w {
                    let dst = ((y * win_w + x) * 4) as usize;
                    if y < top_h {
                        let si = ((y * win_w + x) * 4) as usize;
                        bgra[dst..dst + 4].copy_from_slice(&top_bar.bgra[si..si + 4]);
                    } else if y >= win_h - bot_h {
                        let sy = y - (win_h - bot_h);
                        let si = ((sy * win_w + x) * 4) as usize;
                        bgra[dst..dst + 4].copy_from_slice(&bot_bar.bgra[si..si + 4]);
                    } else if x < sidebar_w {
                        let si = ((y * sidebar_w + x) * 4) as usize;
                        bgra[dst..dst + 4].copy_from_slice(&sidebar.bgra[si..si + 4]);
                    } else if x >= win_w - scrollbar_w {
                        // Moving scrollbar thumb travels DOWN as content scrolls UP.
                        let c = if y >= thumb_y && y < thumb_y + 60 {
                            120
                        } else {
                            42
                        };
                        bgra[dst..dst + 4].copy_from_slice(&[c, c, c, 255]);
                    } else {
                        let sy = offset_y + (y - top_h);
                        let sx = x - sidebar_w;
                        let si = ((sy * code_w + sx) * 4) as usize;
                        bgra[dst..dst + 4].copy_from_slice(&code[si..si + 4]);
                    }
                }
            }
            ImageBuf {
                width: win_w,
                height: win_h,
                bgra,
            }
        };

        let mut st = StitchState::new(compose(0));
        assert_eq!(st.push_frame(compose(104)), StitchOutcome::Appended(104));
        assert_eq!(st.push_frame(compose(228)), StitchOutcome::Appended(124));
        assert_eq!(st.push_frame(compose(360)), StitchOutcome::Appended(132));
        assert_eq!(st.height, win_h + 360);
    }

    #[test]
    fn handles_sticky_header_with_animated_top_progress_bar() {
        let w = 360u32;
        let win_h = 360u32;
        let hdr_h = 44u32;
        let doc = make_synthetic_doc(w, 1000);
        let header = make_synthetic_doc(w, hdr_h);

        let compose = |offset_y: u32, progress_w: u32| -> ImageBuf {
            let mut bgra = Vec::with_capacity((w * win_h * 4) as usize);
            let mut hdr = header.bgra.clone();
            // Rows 0..3 are an animated reading progress bar changing on every frame!
            for y in 0..3u32 {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    if x < progress_w {
                        hdr[i..i + 4].copy_from_slice(&[255, 119, 22, 255]);
                    } else {
                        hdr[i..i + 4].copy_from_slice(&[235, 235, 235, 255]);
                    }
                }
            }
            bgra.extend_from_slice(&hdr);
            bgra.extend_from_slice(&doc.crop(0, offset_y, w, win_h - hdr_h).bgra);
            ImageBuf {
                width: w,
                height: win_h,
                bgra,
            }
        };

        let mut st = StitchState::new(compose(0, 40));
        assert_eq!(st.push_frame(compose(88, 120)), StitchOutcome::Appended(88));
        assert_eq!(st.push_frame(compose(176, 220)), StitchOutcome::Appended(88));
        let (top, _) = st.sticky_bands();
        assert!(
            top >= 38 && top <= 50,
            "animated 3px progress bar must not blind sticky header detection (got top={top})"
        );
    }

    #[test]
    fn blank_white_margins_are_not_misclassified_as_sticky() {
        let w = 320u32;
        let win_h = 340u32;
        let mut doc = make_synthetic_doc(w, 900);
        // Make top 60px and rows 280..340 pure white on Frame 0.
        for y in 0..60u32 {
            let off = (y * w * 4) as usize;
            doc.bgra[off..off + (w * 4) as usize].fill(255);
        }
        for y in 280..380u32 {
            let off = (y * w * 4) as usize;
            doc.bgra[off..off + (w * 4) as usize].fill(255);
        }
        let mut st = StitchState::new(doc.crop(0, 0, w, win_h));
        assert_eq!(
            st.push_frame(doc.crop(0, 28, w, win_h)),
            StitchOutcome::Appended(28)
        );
        assert_eq!(
            st.sticky_bands(),
            (0, 0),
            "blank white margins must not be flagged as sticky bars"
        );
    }

    #[test]
    fn smooth_scroll_micro_step_batching_produces_exact_height() {
        let doc = make_synthetic_doc(320, 1000);
        let mut st = StitchState::new(doc.crop(0, 0, 320, 300));
        // Tiny 4px mid-animation frame is deferred when min_step=20.
        assert_eq!(
            st.push_frame_with_min_step(doc.crop(0, 4, 320, 300), 20),
            StitchOutcome::Deferred
        );
        assert_eq!(st.height, 300);
        // Next mid-animation jump reaches 116px -> commits immediately.
        assert_eq!(
            st.push_frame_with_min_step(doc.crop(0, 116, 320, 300), 20),
            StitchOutcome::Appended(116)
        );
        // Final 9px ease-out is deferred while moving, then committed once settled (min_step=1).
        assert_eq!(
            st.push_frame_with_min_step(doc.crop(0, 125, 320, 300), 20),
            StitchOutcome::Deferred
        );
        assert_eq!(
            st.push_frame_with_min_step(doc.crop(0, 125, 320, 300), 1),
            StitchOutcome::Appended(9)
        );
        assert_eq!(st.height, 425);
        assert_eq!(st.frame_count, 3);
    }
}
