//! Stride-aware 4x4 cell reduction, validity hold, and `W3D2` packet encoding.

use std::fmt;

use serde::Serialize;

pub const SRC_W: u32 = 640;
pub const SRC_H: u32 = 360;
pub const GRID_W: u32 = 160;
pub const GRID_H: u32 = 90;
pub const SAMPLE_STRIDE: u32 = 4;

pub const DEPTH_LEN: usize = (GRID_W * GRID_H) as usize * 2;
pub const RGB_LEN: usize = (GRID_W * GRID_H) as usize * 3;
pub const MAGIC: &[u8; 4] = b"W3D2";

const DEPTH_BPP: usize = 2;
const RGB_BPP: usize = 3;
const CELL_SAMPLES: usize = (SAMPLE_STRIDE * SAMPLE_STRIDE) as usize;
const FRESH_MIN_SAMPLES: usize = 4;
const SPREAD_LIMIT_MM: u16 = 100;

#[derive(Debug, Clone, Copy)]
pub struct FrameView<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride_bytes: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct PacketMeta {
    pub seq: u64,
    pub t_ms: u64,
    pub fps: f64,
    pub dropped: u64,
    pub sync_skew_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacketError {
    WrongDimensions {
        stream: &'static str,
        width: u32,
        height: u32,
        expected_width: u32,
        expected_height: u32,
    },
    StrideTooSmall {
        stream: &'static str,
        stride_bytes: usize,
        minimum: usize,
    },
    Truncated {
        stream: &'static str,
        needed: usize,
        available: usize,
    },
}

impl fmt::Display for PacketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongDimensions {
                stream,
                width,
                height,
                expected_width,
                expected_height,
            } => write!(
                f,
                "{stream}: observed dimensions {width}x{height}; expected {expected_width}x{expected_height}"
            ),
            Self::StrideTooSmall {
                stream,
                stride_bytes,
                minimum,
            } => write!(
                f,
                "{stream}: stride {stride_bytes} bytes is smaller than the minimum {minimum}"
            ),
            Self::Truncated {
                stream,
                needed,
                available,
            } => write!(
                f,
                "{stream}: storage has {available} bytes; needs at least {needed}"
            ),
        }
    }
}

impl std::error::Error for PacketError {}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CellCounts {
    pub fresh_cells: u32,
    pub held_cells: u32,
    pub edge_rejected_cells: u32,
    pub sparse_cells: u32,
}

#[derive(Serialize)]
struct Header {
    seq: u64,
    t_ms: u64,
    fps: f64,
    dropped: u64,
    cols: u32,
    rows: u32,
    depth_len: u32,
    rgb_len: u32,
    sync_skew_us: u64,
    fresh_cells: u32,
    held_cells: u32,
    edge_rejected_cells: u32,
    sparse_cells: u32,
}

fn validate_view(
    stream: &'static str,
    view: FrameView<'_>,
    expected_width: u32,
    expected_height: u32,
    bpp: usize,
) -> Result<(), PacketError> {
    if view.width != expected_width || view.height != expected_height {
        return Err(PacketError::WrongDimensions {
            stream,
            width: view.width,
            height: view.height,
            expected_width,
            expected_height,
        });
    }

    let row_bytes = (expected_width as usize)
        .checked_mul(bpp)
        .ok_or(PacketError::Truncated {
            stream,
            needed: usize::MAX,
            available: view.data.len(),
        })?;
    if view.stride_bytes < row_bytes {
        return Err(PacketError::StrideTooSmall {
            stream,
            stride_bytes: view.stride_bytes,
            minimum: row_bytes,
        });
    }

    let rows_before_last = (expected_height as usize) - 1;
    let needed = view
        .stride_bytes
        .checked_mul(rows_before_last)
        .and_then(|prefix| prefix.checked_add(row_bytes))
        .ok_or(PacketError::Truncated {
            stream,
            needed: usize::MAX,
            available: view.data.len(),
        })?;
    if view.data.len() < needed {
        return Err(PacketError::Truncated {
            stream,
            needed,
            available: view.data.len(),
        });
    }
    Ok(())
}

fn round_fps(fps: f64) -> f64 {
    (fps * 10.0).round() / 10.0
}

pub struct WireframeProcessor {
    present: Vec<bool>,
    streak: Vec<u8>,
    stored_depth: Vec<u16>,
    hold: Option<u8>,
}

impl Default for WireframeProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl WireframeProcessor {
    pub fn new() -> Self {
        let cells = (GRID_W * GRID_H) as usize;
        Self {
            present: vec![false; cells],
            streak: vec![0; cells],
            stored_depth: vec![0; cells],
            hold: None,
        }
    }

    pub fn reset(&mut self) {
        self.clear_cells();
        self.hold = None;
    }

    fn clear_cells(&mut self) {
        self.present.fill(false);
        self.streak.fill(0);
        self.stored_depth.fill(0);
    }

    pub fn process(
        &mut self,
        meta: PacketMeta,
        hold: u8,
        depth: FrameView<'_>,
        rgb: FrameView<'_>,
    ) -> Result<Vec<u8>, PacketError> {
        validate_view("depth", depth, SRC_W, SRC_H, DEPTH_BPP)?;
        validate_view("rgb", rgb, GRID_W, GRID_H, RGB_BPP)?;

        if self.hold != Some(hold) {
            self.clear_cells();
            self.hold = Some(hold);
        }

        let mut counts = CellCounts::default();
        let mut depth_out = Vec::with_capacity(DEPTH_LEN);
        let stride = SAMPLE_STRIDE as usize;

        for gy in 0..GRID_H as usize {
            let row_y = gy * stride;
            for gx in 0..GRID_W as usize {
                let idx = gy * GRID_W as usize + gx;
                let col_x = gx * stride;
                let mut samples = [0_u16; CELL_SAMPLES];
                let mut count = 0_usize;
                for dy in 0..stride {
                    let row = (row_y + dy) * depth.stride_bytes + col_x * DEPTH_BPP;
                    for dx in 0..stride {
                        let offset = row + dx * DEPTH_BPP;
                        let sample =
                            u16::from_ne_bytes([depth.data[offset], depth.data[offset + 1]]);
                        if sample != 0 {
                            samples[count] = sample;
                            count += 1;
                        }
                    }
                }

                let emitted = if count >= FRESH_MIN_SAMPLES {
                    let nonzero = &mut samples[..count];
                    nonzero.sort_unstable();
                    let spread = nonzero[count - 1] - nonzero[0];
                    if spread <= SPREAD_LIMIT_MM {
                        let median = if count % 2 == 0 {
                            let a = nonzero[count / 2 - 1] as u32;
                            let b = nonzero[count / 2] as u32;
                            ((a + b + 1) / 2) as u16
                        } else {
                            nonzero[count / 2]
                        };
                        self.present[idx] = true;
                        self.streak[idx] = 0;
                        self.stored_depth[idx] = median;
                        counts.fresh_cells += 1;
                        median
                    } else {
                        self.present[idx] = false;
                        self.streak[idx] = 0;
                        self.stored_depth[idx] = 0;
                        counts.edge_rejected_cells += 1;
                        0
                    }
                } else {
                    if count > 0 {
                        counts.sparse_cells += 1;
                    }
                    if self.present[idx] && self.streak[idx] < hold {
                        self.streak[idx] += 1;
                        counts.held_cells += 1;
                        self.stored_depth[idx]
                    } else {
                        self.present[idx] = false;
                        self.streak[idx] = 0;
                        self.stored_depth[idx] = 0;
                        0
                    }
                };
                depth_out.extend_from_slice(&emitted.to_le_bytes());
            }
        }
        debug_assert_eq!(depth_out.len(), DEPTH_LEN);

        let mut header = serde_json::to_vec(&Header {
            seq: meta.seq,
            t_ms: meta.t_ms,
            fps: round_fps(meta.fps),
            dropped: meta.dropped,
            cols: GRID_W,
            rows: GRID_H,
            depth_len: DEPTH_LEN as u32,
            rgb_len: RGB_LEN as u32,
            sync_skew_us: meta.sync_skew_us,
            fresh_cells: counts.fresh_cells,
            held_cells: counts.held_cells,
            edge_rejected_cells: counts.edge_rejected_cells,
            sparse_cells: counts.sparse_cells,
        })
        .map_err(|_| PacketError::Truncated {
            stream: "header",
            needed: 0,
            available: 0,
        })?;
        let padding = (4 - (header.len() % 4)) % 4;
        header.resize(header.len() + padding, b' ');

        let mut out = Vec::with_capacity(8 + header.len() + DEPTH_LEN + RGB_LEN);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(header.len() as u32).to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(&depth_out);

        let rgb_row_bytes = (GRID_W as usize) * RGB_BPP;
        for y in 0..GRID_H as usize {
            let start = y * rgb.stride_bytes;
            out.extend_from_slice(&rgb.data[start..start + rgb_row_bytes]);
        }

        debug_assert_eq!(out.len(), 8 + header.len() + DEPTH_LEN + RGB_LEN);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const DEPTH_STRIDE: usize = (SRC_W as usize) * DEPTH_BPP;
    const RGB_STRIDE: usize = (GRID_W as usize) * RGB_BPP;

    fn zero_depth() -> Vec<u8> {
        vec![0_u8; DEPTH_STRIDE * SRC_H as usize]
    }

    fn depth_view(data: &[u8]) -> FrameView<'_> {
        FrameView {
            data,
            width: SRC_W,
            height: SRC_H,
            stride_bytes: DEPTH_STRIDE,
        }
    }

    fn rgb_view(data: &[u8]) -> FrameView<'_> {
        FrameView {
            data,
            width: GRID_W,
            height: GRID_H,
            stride_bytes: RGB_STRIDE,
        }
    }

    fn synthetic_rgb() -> Vec<u8> {
        let mut data = vec![0_u8; RGB_STRIDE * GRID_H as usize];
        for y in 0..GRID_H as usize {
            for x in 0..GRID_W as usize {
                let off = y * RGB_STRIDE + x * 3;
                data[off] = (x % 251) as u8;
                data[off + 1] = (y % 251) as u8;
                data[off + 2] = ((x + y) % 251) as u8;
            }
        }
        data
    }

    fn meta() -> PacketMeta {
        PacketMeta {
            seq: 7,
            t_ms: 1234,
            fps: 14.26,
            dropped: 3,
            sync_skew_us: 125,
        }
    }

    fn set_pixel(data: &mut [u8], x: usize, y: usize, value: u16) {
        let off = y * DEPTH_STRIDE + x * DEPTH_BPP;
        data[off..off + 2].copy_from_slice(&value.to_ne_bytes());
    }

    /// Writes the given nonzero samples into cell `(gx, gy)` and zeroes the rest.
    fn set_cell(data: &mut [u8], gx: usize, gy: usize, values: &[u16]) {
        for dy in 0..4 {
            for dx in 0..4 {
                set_pixel(data, gx * 4 + dx, gy * 4 + dy, 0);
            }
        }
        for (i, value) in values.iter().enumerate() {
            set_pixel(data, gx * 4 + (i % 4), gy * 4 + (i / 4), *value);
        }
    }

    fn parse(packet: &[u8]) -> (Value, &[u8], &[u8]) {
        assert_eq!(&packet[0..4], MAGIC);
        let header_len = u32::from_le_bytes(packet[4..8].try_into().unwrap()) as usize;
        let header_raw = &packet[8..8 + header_len];
        assert_eq!(header_len % 4, 0);
        let header: Value = serde_json::from_slice(header_raw).unwrap();
        let depth_start = 8 + header_len;
        let rgb_start = depth_start + DEPTH_LEN;
        (header, &packet[depth_start..rgb_start], &packet[rgb_start..])
    }

    fn cell_depth(depth: &[u8], gx: usize, gy: usize) -> u16 {
        let off = (gy * GRID_W as usize + gx) * 2;
        u16::from_le_bytes(depth[off..off + 2].try_into().unwrap())
    }

    #[test]
    fn aggregates_4x4_cell_excluding_zeros_with_round_half_up_median() {
        let mut depth = zero_depth();
        // 4 nonzero samples: sorted [1000, 1000, 1001, 1002], middle pair averages to 1000.5 -> 1001.
        set_cell(&mut depth, 5, 7, &[1000, 1000, 1001, 1002]);
        // Odd count with zeros excluded: 5 samples sorted [10, 20, 30, 40, 50] -> 30.
        set_cell(&mut depth, 6, 7, &[50, 10, 30, 20, 40]);
        let rgb = synthetic_rgb();
        let mut processor = WireframeProcessor::new();
        let packet = processor
            .process(meta(), 2, depth_view(&depth), rgb_view(&rgb))
            .unwrap();
        let (header, depth_out, _) = parse(&packet);

        assert_eq!(cell_depth(depth_out, 5, 7), 1001);
        assert_eq!(cell_depth(depth_out, 6, 7), 30);
        assert_eq!(cell_depth(depth_out, 0, 0), 0);
        assert_eq!(header["fresh_cells"], 2);
        assert_eq!(header["edge_rejected_cells"], 0);
        assert_eq!(header["sparse_cells"], 0);
        assert_eq!(header["held_cells"], 0);
    }

    #[test]
    fn classifies_counts_and_spread_thresholds() {
        let mut depth = zero_depth();
        // Exactly 4 valid pixels are accepted as fresh.
        set_cell(&mut depth, 0, 0, &[1500, 1500, 1500, 1500]);
        // 3 nonzero pixels are sparse, not fresh.
        set_cell(&mut depth, 1, 0, &[1500, 1500, 1500]);
        // Spread exactly 100 mm is accepted.
        set_cell(&mut depth, 2, 0, &[1000, 1000, 1050, 1100]);
        // Spread 101 mm is edge-rejected.
        set_cell(&mut depth, 3, 0, &[1000, 1000, 1050, 1101]);
        let rgb = synthetic_rgb();
        let mut processor = WireframeProcessor::new();
        let packet = processor
            .process(meta(), 2, depth_view(&depth), rgb_view(&rgb))
            .unwrap();
        let (header, depth_out, _) = parse(&packet);

        assert_eq!(cell_depth(depth_out, 0, 0), 1500);
        assert_eq!(cell_depth(depth_out, 1, 0), 0);
        assert_eq!(cell_depth(depth_out, 2, 0), 1025);
        assert_eq!(cell_depth(depth_out, 3, 0), 0);
        assert_eq!(header["fresh_cells"], 2);
        assert_eq!(header["sparse_cells"], 1);
        assert_eq!(header["edge_rejected_cells"], 1);
        assert_eq!(header["held_cells"], 0);
    }

    #[test]
    fn hold_sequence_holds_sparse_and_empty_then_drops() {
        let mut depth = zero_depth();
        set_cell(&mut depth, 2, 3, &[2000; 16]);
        set_cell(&mut depth, 4, 3, &[3000; 16]);
        let rgb = synthetic_rgb();
        let mut processor = WireframeProcessor::new();
        let frame = |processor: &mut WireframeProcessor, depth: &[u8], hold: u8| {
            let packet = processor
                .process(meta(), hold, depth_view(depth), rgb_view(&rgb))
                .unwrap();
            let (header, depth_out, _) = parse(&packet);
            (
                header.clone(),
                cell_depth(depth_out, 2, 3),
                cell_depth(depth_out, 4, 3),
            )
        };

        let (h0, a0, b0) = frame(&mut processor, &depth, 2);
        assert_eq!((a0, b0), (2000, 3000));
        assert_eq!(h0["fresh_cells"], 2);

        // Frame 1: cell (2,3) sparse, cell (4,3) empty; both held on first miss.
        set_cell(&mut depth, 2, 3, &[1, 2, 3]);
        set_cell(&mut depth, 4, 3, &[]);
        let (h1, a1, b1) = frame(&mut processor, &depth, 2);
        assert_eq!((a1, b1), (2000, 3000));
        assert_eq!(h1["held_cells"], 2);
        assert_eq!(h1["sparse_cells"], 1);
        assert_eq!(h1["fresh_cells"], 0);

        // Frame 2: second miss is still held.
        let (h2, a2, b2) = frame(&mut processor, &depth, 2);
        assert_eq!((a2, b2), (2000, 3000));
        assert_eq!(h2["held_cells"], 2);
        assert_eq!(h2["sparse_cells"], 1);

        // Frame 3: third miss exceeds hold=2; both drop. Only cell (2,3) is sparse now.
        set_cell(&mut depth, 2, 3, &[]);
        set_cell(&mut depth, 4, 3, &[1, 2, 3]);
        let (h3, a3, b3) = frame(&mut processor, &depth, 2);
        assert_eq!((a3, b3), (0, 0));
        assert_eq!(h3["held_cells"], 0);
        assert_eq!(h3["sparse_cells"], 1);
        assert_eq!(h3["fresh_cells"], 0);
    }

    #[test]
    fn edge_rejection_clears_held_state_and_hold_zero_drops() {
        let mut depth = zero_depth();
        set_cell(&mut depth, 0, 0, &[2000; 16]);
        let rgb = synthetic_rgb();
        let mut processor = WireframeProcessor::new();
        let run = |processor: &mut WireframeProcessor, depth: &[u8], hold: u8| {
            let packet = processor
                .process(meta(), hold, depth_view(depth), rgb_view(&rgb))
                .unwrap();
            let (header, depth_out, _) = parse(&packet);
            (header.clone(), cell_depth(depth_out, 0, 0))
        };

        assert_eq!(run(&mut processor, &depth, 2).1, 2000);
        // Sparse frame is held once.
        set_cell(&mut depth, 0, 0, &[1, 2, 3]);
        let (held, z) = run(&mut processor, &depth, 2);
        assert_eq!(z, 2000);
        assert_eq!(held["held_cells"], 1);

        // Edge rejection clears held state immediately.
        set_cell(&mut depth, 0, 0, &[1000, 1000, 1101, 1101]);
        let (edge, z) = run(&mut processor, &depth, 2);
        assert_eq!(z, 0);
        assert_eq!(edge["edge_rejected_cells"], 1);
        assert_eq!(edge["held_cells"], 0);

        // Subsequent sparse miss cannot recover the discarded stored depth.
        set_cell(&mut depth, 0, 0, &[1, 2, 3]);
        let (after, z) = run(&mut processor, &depth, 2);
        assert_eq!(z, 0);
        assert_eq!(after["held_cells"], 0);
        assert_eq!(after["sparse_cells"], 1);

        // hold=0 disables holding entirely.
        set_cell(&mut depth, 0, 0, &[2000; 16]);
        assert_eq!(run(&mut processor, &depth, 0).1, 2000);
        set_cell(&mut depth, 0, 0, &[1, 2, 3]);
        let (zero_hold, z) = run(&mut processor, &depth, 0);
        assert_eq!(z, 0);
        assert_eq!(zero_hold["held_cells"], 0);
    }

    #[test]
    fn hold_change_clears_state_before_processing() {
        let mut depth = zero_depth();
        set_cell(&mut depth, 0, 0, &[2000; 16]);
        let rgb = synthetic_rgb();
        let mut processor = WireframeProcessor::new();
        let run = |processor: &mut WireframeProcessor, depth: &[u8], hold: u8| {
            let packet = processor
                .process(meta(), hold, depth_view(depth), rgb_view(&rgb))
                .unwrap();
            let (header, depth_out, _) = parse(&packet);
            (header.clone(), cell_depth(depth_out, 0, 0))
        };

        assert_eq!(run(&mut processor, &depth, 2).1, 2000);
        set_cell(&mut depth, 0, 0, &[1, 2, 3]);
        let (held, z) = run(&mut processor, &depth, 2);
        assert_eq!(z, 2000);
        assert_eq!(held["held_cells"], 1);

        // Changing hold clears present/streak/stored depth before the sparse frame.
        let (changed, z) = run(&mut processor, &depth, 3);
        assert_eq!(z, 0);
        assert_eq!(changed["held_cells"], 0);
        assert_eq!(changed["sparse_cells"], 1);
    }

    #[test]
    fn samples_padded_depth_and_copies_padded_rgb_rows_without_padding() {
        let depth_stride = DEPTH_STRIDE + 48;
        let mut depth = vec![0xEE_u8; depth_stride * SRC_H as usize];
        // Clear all pixels to zero except the target cell; padding remains 0xEE.
        for y in 0..SRC_H as usize {
            let row = y * depth_stride;
            depth[row..row + DEPTH_STRIDE].fill(0);
        }
        let gx = 5_usize;
        let gy = 7_usize;
        // Cell (5,7) starts at source pixel (20,28).
        for (i, value) in [1000_u16, 1000, 1002, 1004].into_iter().enumerate() {
            let x = gx * 4 + (i % 4);
            let y = gy * 4 + (i / 4);
            let off = y * depth_stride + x * DEPTH_BPP;
            depth[off..off + 2].copy_from_slice(&value.to_ne_bytes());
        }

        let rgb_stride = RGB_STRIDE + 12;
        let mut rgb = vec![0xDD_u8; rgb_stride * GRID_H as usize];
        for y in 0..GRID_H as usize {
            for x in 0..GRID_W as usize {
                let off = y * rgb_stride + x * 3;
                rgb[off] = x as u8;
                rgb[off + 1] = y as u8;
                rgb[off + 2] = (x + y) as u8;
            }
        }

        let mut processor = WireframeProcessor::new();
        let packet = processor
            .process(
                meta(),
                2,
                FrameView {
                    data: &depth,
                    width: SRC_W,
                    height: SRC_H,
                    stride_bytes: depth_stride,
                },
                FrameView {
                    data: &rgb,
                    width: GRID_W,
                    height: GRID_H,
                    stride_bytes: rgb_stride,
                },
            )
            .unwrap();
        let (_, depth_out, rgb_out) = parse(&packet);

        assert_eq!(cell_depth(depth_out, gx, gy), 1001);
        assert_eq!(cell_depth(depth_out, 0, 0), 0);
        assert_eq!(rgb_out.len(), RGB_LEN);
        for y in [0_usize, 1, 42, GRID_H as usize - 1] {
            for x in [0_usize, 1, 159] {
                let off = (y * GRID_W as usize + x) * 3;
                assert_eq!(rgb_out[off], x as u8);
                assert_eq!(rgb_out[off + 1], y as u8);
                assert_eq!(rgb_out[off + 2], (x + y) as u8);
            }
        }
    }

    #[test]
    fn rejects_wrong_dimensions_bad_stride_and_truncated_storage() {
        let depth = zero_depth();
        let rgb = synthetic_rgb();
        let mut processor = WireframeProcessor::new();

        let err = processor
            .process(
                meta(),
                2,
                FrameView {
                    height: 358,
                    ..depth_view(&depth)
                },
                rgb_view(&rgb),
            )
            .unwrap_err();
        assert!(matches!(err, PacketError::WrongDimensions { stream: "depth", .. }));

        let err = processor
            .process(
                meta(),
                2,
                depth_view(&depth),
                FrameView {
                    width: 159,
                    ..rgb_view(&rgb)
                },
            )
            .unwrap_err();
        assert!(matches!(err, PacketError::WrongDimensions { stream: "rgb", .. }));

        let err = processor
            .process(
                meta(),
                2,
                FrameView {
                    stride_bytes: DEPTH_STRIDE - 2,
                    ..depth_view(&depth)
                },
                rgb_view(&rgb),
            )
            .unwrap_err();
        assert!(matches!(err, PacketError::StrideTooSmall { stream: "depth", .. }));

        let err = processor
            .process(
                meta(),
                2,
                depth_view(&depth),
                FrameView {
                    stride_bytes: RGB_STRIDE - 1,
                    ..rgb_view(&rgb)
                },
            )
            .unwrap_err();
        assert!(matches!(err, PacketError::StrideTooSmall { stream: "rgb", .. }));

        let depth_needed = DEPTH_STRIDE * (SRC_H as usize - 1) + SRC_W as usize * DEPTH_BPP;
        let err = processor
            .process(meta(), 2, depth_view(&depth[..depth_needed - 1]), rgb_view(&rgb))
            .unwrap_err();
        assert!(matches!(err, PacketError::Truncated { stream: "depth", .. }));

        let rgb_needed = RGB_STRIDE * (GRID_H as usize - 1) + GRID_W as usize * RGB_BPP;
        let err = processor
            .process(
                meta(),
                2,
                depth_view(&depth),
                rgb_view(&rgb[..rgb_needed - 1]),
            )
            .unwrap_err();
        assert!(matches!(err, PacketError::Truncated { stream: "rgb", .. }));
    }

    #[test]
    fn header_order_fps_alignment_counts_and_payload_lengths() {
        let mut depth = zero_depth();
        set_cell(&mut depth, 0, 0, &[1000; 16]); // fresh
        set_cell(&mut depth, 1, 0, &[1000, 1000, 1101, 1101]); // edge-rejected
        set_cell(&mut depth, 2, 0, &[1000, 1000, 1000]); // sparse
        // Cell (3,0) and all others are empty.
        let rgb = synthetic_rgb();
        let mut processor = WireframeProcessor::new();
        let packet = processor
            .process(
                PacketMeta {
                    seq: 9,
                    t_ms: 1000,
                    fps: 14.26,
                    dropped: 2,
                    sync_skew_us: 125,
                },
                2,
                depth_view(&depth),
                rgb_view(&rgb),
            )
            .unwrap();

        let header_len = u32::from_le_bytes(packet[4..8].try_into().unwrap()) as usize;
        assert_eq!(packet.len(), 8 + header_len + DEPTH_LEN + RGB_LEN);
        assert_eq!(DEPTH_LEN, 28_800);
        assert_eq!(RGB_LEN, 43_200);
        assert_eq!(&packet[0..4], b"W3D2");

        let raw = std::str::from_utf8(&packet[8..8 + header_len]).unwrap();
        let trimmed_len = raw.trim_end().len();
        let padding = header_len - trimmed_len;
        assert!(padding < 4, "padding must be 0..3 bytes, got {padding}");
        assert!(raw[..trimmed_len].ends_with('}'));
        assert!(raw[trimmed_len..].bytes().all(|b| b == b' '));
        assert_eq!(header_len % 4, 0);

        let keys = [
            "\"seq\":9",
            "\"t_ms\":1000",
            "\"fps\":14.3",
            "\"dropped\":2",
            "\"cols\":160",
            "\"rows\":90",
            "\"depth_len\":28800",
            "\"rgb_len\":43200",
            "\"sync_skew_us\":125",
            "\"fresh_cells\":1",
            "\"held_cells\":0",
            "\"edge_rejected_cells\":1",
            "\"sparse_cells\":1",
        ];
        let mut last = 0;
        for key in keys {
            let at = raw.find(key).unwrap_or_else(|| panic!("missing {key} in {raw}"));
            assert!(at >= last, "{key} out of order in {raw}");
            last = at + key.len();
        }

        let (header, depth_out, rgb_out) = parse(&packet);
        assert_eq!(header["fps"].as_f64().unwrap(), 14.3);
        assert_eq!(header["sync_skew_us"], 125);
        assert_eq!(header["fresh_cells"], 1);
        assert_eq!(header["held_cells"], 0);
        assert_eq!(header["edge_rejected_cells"], 1);
        assert_eq!(header["sparse_cells"], 1);
        assert_eq!(depth_out.len(), DEPTH_LEN);
        assert_eq!(rgb_out.len(), RGB_LEN);
        assert_eq!(cell_depth(depth_out, 0, 0), 1000);
        assert_eq!(cell_depth(depth_out, 1, 0), 0);
        assert_eq!(cell_depth(depth_out, 2, 0), 0);
        // RGB is copied regardless of depth validity.
        assert_eq!(rgb_out[0..3], [0, 0, 0]);
        let edge_cell_rgb = 1 * 3;
        assert_eq!(
            &rgb_out[edge_cell_rgb..edge_cell_rgb + 3],
            &[1, 0, 1]
        );
        assert_eq!(
            &rgb_out[(GRID_H as usize - 1) * GRID_W as usize * 3..][..3],
            &[0, GRID_H as u8 - 1, GRID_H as u8 - 1]
        );
    }
}
