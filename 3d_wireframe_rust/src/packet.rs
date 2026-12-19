//! Stride-aware sampling and `W3D1` packet encoding.

use std::fmt;

use serde::Serialize;

pub const SRC_W: u32 = 640;
pub const SRC_H: u32 = 360;
pub const GRID_W: u32 = 160;
pub const GRID_H: u32 = 90;
pub const SAMPLE_STRIDE: u32 = 4;

pub const DEPTH_LEN: usize = (GRID_W * GRID_H) as usize * 2;
pub const RGB_LEN: usize = (GRID_W * GRID_H) as usize * 3;
pub const MAGIC: &[u8; 4] = b"W3D1";

const DEPTH_BPP: usize = 2;
const RGB_BPP: usize = 3;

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

pub fn encode_packet(
    meta: PacketMeta,
    depth: FrameView<'_>,
    rgb: FrameView<'_>,
) -> Result<Vec<u8>, PacketError> {
    validate_view("depth", depth, SRC_W, SRC_H, DEPTH_BPP)?;
    validate_view("rgb", rgb, GRID_W, GRID_H, RGB_BPP)?;

    let mut header = serde_json::to_vec(&Header {
        seq: meta.seq,
        t_ms: meta.t_ms,
        fps: (meta.fps * 10.0).round() / 10.0,
        dropped: meta.dropped,
        cols: GRID_W,
        rows: GRID_H,
        depth_len: DEPTH_LEN as u32,
        rgb_len: RGB_LEN as u32,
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

    let depth_step = (SAMPLE_STRIDE as usize) * DEPTH_BPP;
    for y in 0..GRID_H as usize {
        let row = (y * SAMPLE_STRIDE as usize) * depth.stride_bytes;
        for x in 0..GRID_W as usize {
            let offset = row + x * depth_step;
            let sample = u16::from_ne_bytes([depth.data[offset], depth.data[offset + 1]]);
            out.extend_from_slice(&sample.to_le_bytes());
        }
    }

    let rgb_row_bytes = (GRID_W as usize) * RGB_BPP;
    for y in 0..GRID_H as usize {
        let start = y * rgb.stride_bytes;
        out.extend_from_slice(&rgb.data[start..start + rgb_row_bytes]);
    }

    debug_assert_eq!(out.len(), 8 + header.len() + DEPTH_LEN + RGB_LEN);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn padded_depth() -> Vec<u8> {
        let stride = (SRC_W as usize) * DEPTH_BPP + 48;
        let mut data = vec![0xEE; stride * SRC_H as usize];
        for y in 0..SRC_H as usize {
            for x in 0..SRC_W as usize {
                let value = ((x * 3 + y * 7) % 60_000) as u16;
                let off = y * stride + x * DEPTH_BPP;
                data[off..off + 2].copy_from_slice(&value.to_ne_bytes());
            }
        }
        data
    }

    fn depth_view(data: &[u8]) -> FrameView<'_> {
        FrameView {
            data,
            width: SRC_W,
            height: SRC_H,
            stride_bytes: (SRC_W as usize) * DEPTH_BPP + 48,
        }
    }

    fn synthetic_rgb() -> (Vec<u8>, usize) {
        let stride = (GRID_W as usize) * RGB_BPP + 12;
        let mut data = vec![0xDD; stride * GRID_H as usize];
        for y in 0..GRID_H as usize {
            for x in 0..GRID_W as usize {
                let off = y * stride + x * 3;
                data[off] = x as u8;
                data[off + 1] = y as u8;
                data[off + 2] = (x + y) as u8;
            }
        }
        (data, stride)
    }

    fn rgb_view(data: &[u8], stride: usize) -> FrameView<'_> {
        FrameView {
            data,
            width: GRID_W,
            height: GRID_H,
            stride_bytes: stride,
        }
    }

    fn meta() -> PacketMeta {
        PacketMeta {
            seq: 7,
            t_ms: 1234,
            fps: 14.26,
            dropped: 3,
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

    #[test]
    fn samples_padded_depth_at_expected_grid_positions() {
        let depth_data = padded_depth();
        let (rgb_data, rgb_stride) = synthetic_rgb();
        let packet = encode_packet(
            meta(),
            depth_view(&depth_data),
            rgb_view(&rgb_data, rgb_stride),
        )
        .unwrap();
        let (_, depth, _) = parse(&packet);

        let sample = |gx: usize, gy: usize| -> u16 {
            let off = (gy * GRID_W as usize + gx) * 2;
            u16::from_le_bytes(depth[off..off + 2].try_into().unwrap())
        };

        assert_eq!(sample(0, 0), 0);
        assert_eq!(sample(1, 1), ((4 * 3 + 4 * 7) % 60_000) as u16);
        assert_eq!(
            sample(GRID_W as usize - 1, GRID_H as usize - 1),
            ((636 * 3 + 356 * 7) % 60_000) as u16
        );
    }

    #[test]
    fn copies_rgb_rows_without_padding() {
        let depth_data = padded_depth();
        let (rgb_data, rgb_stride) = synthetic_rgb();
        let packet = encode_packet(
            meta(),
            depth_view(&depth_data),
            rgb_view(&rgb_data, rgb_stride),
        )
        .unwrap();
        let (_, _, rgb) = parse(&packet);
        assert_eq!(rgb.len(), RGB_LEN);

        for y in [0usize, 1, 42, GRID_H as usize - 1] {
            for x in [0usize, 1, 159] {
                let off = (y * GRID_W as usize + x) * 3;
                assert_eq!(rgb[off], x as u8);
                assert_eq!(rgb[off + 1], y as u8);
                assert_eq!(rgb[off + 2], (x + y) as u8);
            }
        }
    }

    #[test]
    fn rejects_wrong_dimensions() {
        let depth_data = padded_depth();
        let (rgb_data, rgb_stride) = synthetic_rgb();

        let mut wrong_depth = depth_view(&depth_data);
        wrong_depth.height = 358;
        let err = encode_packet(meta(), wrong_depth, rgb_view(&rgb_data, rgb_stride))
            .unwrap_err();
        assert!(matches!(err, PacketError::WrongDimensions { stream: "depth", .. }));

        let mut wrong_rgb = rgb_view(&rgb_data, rgb_stride);
        wrong_rgb.width = 160;
        wrong_rgb.height = 89;
        let err = encode_packet(
            meta(),
            depth_view(&depth_data),
            FrameView {
                width: 159,
                ..wrong_rgb
            },
        )
        .unwrap_err();
        assert!(matches!(err, PacketError::WrongDimensions { stream: "rgb", .. }));
    }

    #[test]
    fn rejects_short_stride_and_truncated_storage() {
        let depth_data = padded_depth();
        let (rgb_data, rgb_stride) = synthetic_rgb();

        let err = encode_packet(
            meta(),
            FrameView {
                stride_bytes: (SRC_W as usize) * DEPTH_BPP - 2,
                ..depth_view(&depth_data)
            },
            rgb_view(&rgb_data, rgb_stride),
        )
        .unwrap_err();
        assert!(matches!(err, PacketError::StrideTooSmall { stream: "depth", .. }));

        let err = encode_packet(
            meta(),
            depth_view(&depth_data),
            FrameView {
                stride_bytes: (GRID_W as usize) * RGB_BPP - 1,
                ..rgb_view(&rgb_data, rgb_stride)
            },
        )
        .unwrap_err();
        assert!(matches!(err, PacketError::StrideTooSmall { stream: "rgb", .. }));

        let depth_needed = (SRC_W as usize * DEPTH_BPP + 48) * (SRC_H as usize - 1)
            + SRC_W as usize * DEPTH_BPP;
        let short_depth = &depth_data[..depth_needed - 1];
        let err = encode_packet(
            meta(),
            depth_view(short_depth),
            rgb_view(&rgb_data, rgb_stride),
        )
        .unwrap_err();
        assert!(matches!(err, PacketError::Truncated { stream: "depth", .. }));

        let rgb_needed = rgb_stride * (GRID_H as usize - 1) + GRID_W as usize * RGB_BPP;
        let short_rgb = &rgb_data[..rgb_needed - 1];
        let err = encode_packet(
            meta(),
            depth_view(&depth_data),
            rgb_view(short_rgb, rgb_stride),
        )
        .unwrap_err();
        assert!(matches!(err, PacketError::Truncated { stream: "rgb", .. }));
    }

    #[test]
    fn header_order_fps_alignment_and_payload_lengths() {
        let depth_data = padded_depth();
        let (rgb_data, rgb_stride) = synthetic_rgb();
        let packet = encode_packet(
            PacketMeta {
                seq: 9,
                t_ms: 1000,
                fps: 14.26,
                dropped: 2,
            },
            depth_view(&depth_data),
            rgb_view(&rgb_data, rgb_stride),
        )
        .unwrap();

        let header_len = u32::from_le_bytes(packet[4..8].try_into().unwrap()) as usize;
        assert_eq!(packet.len(), 8 + header_len + DEPTH_LEN + RGB_LEN);
        assert_eq!(DEPTH_LEN, 28_800);
        assert_eq!(RGB_LEN, 43_200);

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
        ];
        let mut last = 0;
        for key in keys {
            let at = raw.find(key).unwrap_or_else(|| panic!("missing {key} in {raw}"));
            assert!(at >= last, "{key} out of order in {raw}");
            last = at + key.len();
        }

        let (header, depth, rgb) = parse(&packet);
        assert_eq!(header["fps"].as_f64().unwrap(), 14.3);
        assert_eq!(depth.len(), DEPTH_LEN);
        assert_eq!(rgb.len(), RGB_LEN);
        assert_eq!(rgb[0..3], [0, 0, 0]);
        assert_eq!(depth[0..2], [0, 0]);
    }
}
