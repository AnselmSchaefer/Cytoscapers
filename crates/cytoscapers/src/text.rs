//! Deterministic font measurement, bounded metric caching across scripts and
//! zoom levels, priority label placement, and crisp built-in bitmap glyphs.

use std::collections::HashMap;

/// Measured bounding box of a single-line label in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    /// Total horizontal advance width in CSS pixels.
    pub width: f64,
    /// Line box height in CSS pixels.
    pub height: f64,
    /// Baseline ascent in CSS pixels.
    pub ascent: f64,
    /// Number of visible spacing clusters measured.
    pub glyph_count: usize,
}

/// Diagnostic counters for [`TextMetricCache`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextCacheStats {
    /// Number of cache lookups satisfied without re-measuring.
    pub hits: u64,
    /// Number of cache lookups that computed metrics and inserted an entry.
    pub misses: u64,
    /// Number of cached entries currently stored.
    pub entries: usize,
    /// Maximum entry count before bounded eviction.
    pub capacity: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    text: String,
    font_size_tenths: u32,
    device_scale_tenths: u32,
}

/// Bounded pure-Rust text metric cache keyed by `(text, font_size, device_scale)`.
///
/// Works identically in headless native tests and browser Wasm without DOM
/// `measureText` round trips. Handles representative scripts:
/// - **Latin / ASCII / Cyrillic / Greek:** proportional monospace-anchored `0.62 × font_size` advance
/// - **CJK ideographs / Kana / Hangul:** full-width `1.00 × font_size` advance
/// - **Arabic / Hebrew / Devanagari combining marks:** zero-width non-spacing marks (`0.0`), base letters `0.58 × font_size`
/// - **Emoji / Pictographs:** wide `1.15 × font_size` advance
#[derive(Debug, Clone)]
pub struct TextMetricCache {
    capacity: usize,
    map: HashMap<CacheKey, TextMetrics>,
    hits: u64,
    misses: u64,
}

impl Default for TextMetricCache {
    fn default() -> Self {
        Self::new(4096)
    }
}

impl TextMetricCache {
    /// Creates a bounded metric cache holding at most `capacity` entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(16),
            map: HashMap::new(),
            hits: 0,
            misses: 0,
        }
    }

    /// Measures `text` at `font_size_css` and `device_scale`, reusing cached
    /// metrics when the quantized key matches.
    pub fn measure(&mut self, text: &str, font_size_css: f64, device_scale: f64) -> TextMetrics {
        let fs = font_size_css.clamp(4.0, 128.0);
        let ds = if device_scale.is_finite() && device_scale > 0.0 {
            device_scale
        } else {
            1.0
        };
        let key = CacheKey {
            text: text.to_owned(),
            font_size_tenths: (fs * 10.0).round() as u32,
            device_scale_tenths: (ds * 10.0).round() as u32,
        };
        if let Some(&cached) = self.map.get(&key) {
            self.hits += 1;
            return cached;
        }
        self.misses += 1;
        let metrics = measure_uncached(text, fs, ds);
        if self.map.len() >= self.capacity {
            // Bounded deterministic eviction: clear half when capacity is exceeded.
            let drop_target = self.capacity / 2;
            let keys: Vec<CacheKey> = self.map.keys().take(drop_target).cloned().collect();
            for k in keys {
                self.map.remove(&k);
            }
        }
        self.map.insert(key, metrics);
        metrics
    }

    /// Returns hit/miss and occupancy statistics.
    pub fn stats(&self) -> TextCacheStats {
        TextCacheStats {
            hits: self.hits,
            misses: self.misses,
            entries: self.map.len(),
            capacity: self.capacity,
        }
    }

    /// Clears all cached entries (used on disposal or font policy change).
    pub fn clear(&mut self) {
        self.map.clear();
    }
}

/// Pure-Rust multi-script advance width heuristic snapped to device pixel grid.
pub fn measure_uncached(text: &str, font_size_css: f64, device_scale: f64) -> TextMetrics {
    let mut advance = 0.0f64;
    let mut glyph_count = 0usize;
    for ch in text.chars() {
        let factor = char_advance_factor(ch);
        if factor > 0.0 {
            advance += font_size_css * factor;
            glyph_count += 1;
        }
    }
    // Snap width to device pixel boundary so 1x and 2x layouts remain crisp.
    let snapped_w = (advance * device_scale).ceil() / device_scale;
    let height = (font_size_css * 1.2 * device_scale).ceil() / device_scale;
    TextMetrics {
        width: snapped_w,
        height,
        ascent: font_size_css * 0.85,
        glyph_count,
    }
}

#[inline]
fn char_advance_factor(ch: char) -> f64 {
    let cp = ch as u32;
    // Zero-width joiners, variation selectors, and combining diacritics (Latin, Arabic, Hebrew, Indic).
    if matches!(
        cp,
        0x0300..=0x036F
            | 0x0591..=0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06ED
            | 0x200B..=0x200F
            | 0xFE00..=0xFE0F
    ) {
        return 0.0;
    }
    // Wide CJK Unified Ideographs, Hiragana, Katakana, Hangul, Fullwidth forms.
    if matches!(
        cp,
        0x3000..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF01..=0xFF60
    ) {
        return 1.0;
    }
    // Emoji & pictographs.
    if matches!(cp, 0x1F300..=0x1FAFF | 0x2600..=0x27BF) {
        return 1.15;
    }
    // Arabic & Hebrew base glyphs.
    if matches!(cp, 0x05D0..=0x05EA | 0x0620..=0x064A | 0x0660..=0x06D5) {
        return 0.58;
    }
    // Narrow ASCII punctuation & whitespace.
    if matches!(ch, ' ' | 'i' | 'l' | 'I' | '!' | '.' | ',' | ':' | ';' | '|' | '\'') {
        return 0.42;
    }
    if matches!(ch, 'W' | 'M' | 'm' | 'w') {
        return 0.78;
    }
    0.62
}

/// One placed label ready for CPU rasterization after priority collision culling.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedLabel {
    /// Dense node row owning this label.
    pub node_row: usize,
    /// Label text.
    pub text: String,
    /// Top-left CSS X coordinate of the label box.
    pub css_x: f64,
    /// Top-left CSS Y coordinate of the label box.
    pub css_y: f64,
    /// Measured width in CSS pixels.
    pub width_css: f64,
    /// Measured height in CSS pixels.
    pub height_css: f64,
    /// Font size in CSS pixels.
    pub font_size_css: f64,
    /// Text colour (`0x00RRGGBB`).
    pub color_rgb: u32,
    /// Opacity (`0.0..=1.0`).
    pub opacity: f64,
    /// True if placed in the priority pass (selected or keyboard-focused).
    pub prioritized: bool,
}

/// Input candidate for deterministic label placement.
#[derive(Debug, Clone)]
pub struct LabelCandidate<'a> {
    pub node_row: usize,
    pub text: &'a str,
    pub anchor_css_x: f64,
    pub anchor_css_y: f64,
    pub font_size_css: f64,
    pub color_rgb: u32,
    pub opacity: f64,
    pub prioritized: bool,
}

/// Places labels deterministically: prioritized (selected/focused) labels first,
/// then remaining labels in draw order, culling boxes that overlap an already
/// placed label or fall completely outside the viewport.
pub fn place_labels(
    candidates: &[LabelCandidate<'_>],
    css_width: f64,
    css_height: f64,
    device_scale: f64,
    cache: &mut TextMetricCache,
) -> Vec<PlacedLabel> {
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    // Stable sort: prioritized labels first, preserving draw order within each tier.
    order.sort_by_key(|&i| !candidates[i].prioritized);

    let mut placed: Vec<PlacedLabel> = Vec::new();
    let pad = 2.0;

    for idx in order {
        let c = &candidates[idx];
        if c.text.is_empty() || c.opacity <= 0.01 {
            continue;
        }
        let m = cache.measure(c.text, c.font_size_css, device_scale);
        let x0 = c.anchor_css_x - m.width * 0.5;
        let y0 = c.anchor_css_y;
        let x1 = x0 + m.width;
        let y1 = y0 + m.height;
        if x1 < 0.0 || y1 < 0.0 || x0 > css_width || y0 > css_height {
            continue;
        }
        let collides = placed.iter().any(|p| {
            let px0 = p.css_x - pad;
            let py0 = p.css_y - pad;
            let px1 = p.css_x + p.width_css + pad;
            let py1 = p.css_y + p.height_css + pad;
            x0 < px1 && x1 > px0 && y0 < py1 && y1 > py0
        });
        if collides {
            continue;
        }
        placed.push(PlacedLabel {
            node_row: c.node_row,
            text: c.text.to_owned(),
            css_x: x0,
            css_y: y0,
            width_css: m.width,
            height_css: m.height,
            font_size_css: c.font_size_css,
            color_rgb: c.color_rgb,
            opacity: c.opacity,
            prioritized: c.prioritized,
        });
    }
    placed
}

/// Crisp 5×7 bitmap glyph (7 rows, low 5 bits left-to-right `bit 4..=0`) for
/// deterministic headless and Wasm CPU label rasterization.
pub(crate) fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}
