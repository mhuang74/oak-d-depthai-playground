#![allow(static_mut_refs)]
// Raw WASM geometry kernel for the browser wireframe page.
// Mirrors rebuildGeometry() in static/app.js:
// W3D1 depth (u16 LE, 160x90) + RGB (160x90x3) -> sampled/validated vertices,
// colors, invalid markers, filtered links, mean, median depth.
// No allocator and no bindgen: inputs and outputs are fixed buffers in linear memory.

const GRID_COLS: usize = 160;
const GRID_ROWS: usize = 90;
const MAX_COUNT: usize = GRID_COLS * GRID_ROWS;
const MAX_LINKS: usize = (GRID_COLS - 1) * GRID_ROWS + (GRID_ROWS - 1) * GRID_COLS;
const DEPTH_LEN: usize = MAX_COUNT * 2;
const RGB_LEN: usize = MAX_COUNT * 3;
const INVALID_SEARCH_RADIUS: i32 = 6;

static mut DEPTH: [u8; DEPTH_LEN] = [0; DEPTH_LEN];
static mut RGB: [u8; RGB_LEN] = [0; RGB_LEN];
static mut VERTS: [f32; MAX_COUNT * 3] = [0.0; MAX_COUNT * 3];
static mut VALID: [u8; MAX_COUNT] = [0; MAX_COUNT];
static mut COLORS: [u8; MAX_COUNT * 3] = [0; MAX_COUNT * 3];
static mut ZMM: [f32; MAX_COUNT] = [0.0; MAX_COUNT];
static mut INVALID_VERTS: [f32; MAX_COUNT * 3] = [0.0; MAX_COUNT * 3];
static mut LINKS_A: [i32; MAX_LINKS] = [0; MAX_LINKS];
static mut LINKS_B: [i32; MAX_LINKS] = [0; MAX_LINKS];
static mut LINKS_Z: [f32; MAX_LINKS] = [0.0; MAX_LINKS];
static mut SMOOTH: [f32; MAX_COUNT] = [0.0; MAX_COUNT];
static mut SMOOTH_VALID: [u8; MAX_COUNT] = [0; MAX_COUNT];
static mut SMOOTH_COLS: u32 = 0;
static mut SORT_BUF: [f32; MAX_COUNT] = [0.0; MAX_COUNT];
static mut COL_INDEX: [u32; GRID_COLS] = [0; GRID_COLS];
static mut ROW_INDEX: [u32; GRID_ROWS] = [0; GRID_ROWS];
static mut MEAN: [f64; 3] = [0.0, 0.0, 2.0];
static mut MEDIAN_Z: f64 = 2.0;
static mut VALID_COUNT: u32 = 0;
static mut INVALID_COUNT: u32 = 0;

#[no_mangle]
pub extern "C" fn depth_ptr() -> *mut u8 {
    std::ptr::addr_of_mut!(DEPTH) as *mut u8
}

#[no_mangle]
pub extern "C" fn rgb_ptr() -> *mut u8 {
    std::ptr::addr_of_mut!(RGB) as *mut u8
}

#[no_mangle]
pub extern "C" fn verts_ptr() -> *mut f32 {
    std::ptr::addr_of_mut!(VERTS) as *mut f32
}

#[no_mangle]
pub extern "C" fn valid_ptr() -> *mut u8 {
    std::ptr::addr_of_mut!(VALID) as *mut u8
}

#[no_mangle]
pub extern "C" fn colors_ptr() -> *mut u8 {
    std::ptr::addr_of_mut!(COLORS) as *mut u8
}

#[no_mangle]
pub extern "C" fn zmm_ptr() -> *mut f32 {
    std::ptr::addr_of_mut!(ZMM) as *mut f32
}

#[no_mangle]
pub extern "C" fn invalid_verts_ptr() -> *mut f32 {
    std::ptr::addr_of_mut!(INVALID_VERTS) as *mut f32
}

#[no_mangle]
pub extern "C" fn links_a_ptr() -> *mut i32 {
    std::ptr::addr_of_mut!(LINKS_A) as *mut i32
}

#[no_mangle]
pub extern "C" fn links_b_ptr() -> *mut i32 {
    std::ptr::addr_of_mut!(LINKS_B) as *mut i32
}

#[no_mangle]
pub extern "C" fn links_z_ptr() -> *mut f32 {
    std::ptr::addr_of_mut!(LINKS_Z) as *mut f32
}

#[no_mangle]
pub extern "C" fn mean_ptr() -> *mut f64 {
    std::ptr::addr_of_mut!(MEAN) as *mut f64
}

#[no_mangle]
pub extern "C" fn median_z() -> f64 {
    unsafe { MEDIAN_Z }
}

#[no_mangle]
pub extern "C" fn valid_count() -> u32 {
    unsafe { VALID_COUNT }
}

#[no_mangle]
pub extern "C" fn invalid_count() -> u32 {
    unsafe { INVALID_COUNT }
}

#[inline(always)]
unsafe fn read_u16_le(base: *const u8, offset: usize) -> u32 {
    (*base.add(offset) as u32) | ((*base.add(offset + 1) as u32) << 8)
}

#[no_mangle]
pub extern "C" fn build(
    cols: u32,
    rows: u32,
    fx: f64,
    fy: f64,
    cx: f64,
    cy: f64,
    min_depth: f64,
    max_depth: f64,
    discontinuity: f64,
    max_link: f64,
    alpha: f64,
    new_frame: u32,
    smooth_reset: u32,
) -> u32 {
    unsafe {
        let cols = cols as usize;
        let rows = rows as usize;
        if cols == 0 || rows == 0 || cols > GRID_COLS || rows > GRID_ROWS {
            VALID_COUNT = 0;
            INVALID_COUNT = 0;
            return 0;
        }
        let count = cols * rows;
        let depth = std::ptr::addr_of!(DEPTH) as *const u8;
        let rgb = std::ptr::addr_of!(RGB) as *const u8;
        let verts = std::ptr::addr_of_mut!(VERTS) as *mut f32;
        let valid = std::ptr::addr_of_mut!(VALID) as *mut u8;
        let colors = std::ptr::addr_of_mut!(COLORS) as *mut u8;
        let zmm = std::ptr::addr_of_mut!(ZMM) as *mut f32;
        let invalid_verts = std::ptr::addr_of_mut!(INVALID_VERTS) as *mut f32;
        let links_a = std::ptr::addr_of_mut!(LINKS_A) as *mut i32;
        let links_b = std::ptr::addr_of_mut!(LINKS_B) as *mut i32;
        let links_z = std::ptr::addr_of_mut!(LINKS_Z) as *mut f32;
        let smooth = std::ptr::addr_of_mut!(SMOOTH) as *mut f32;
        let smooth_valid = std::ptr::addr_of_mut!(SMOOTH_VALID) as *mut u8;
        let sort_buf = std::ptr::addr_of_mut!(SORT_BUF) as *mut f32;
        let col_index = std::ptr::addr_of_mut!(COL_INDEX) as *mut u32;
        let row_index = std::ptr::addr_of_mut!(ROW_INDEX) as *mut u32;

        for i in 0..cols {
            let sx = if cols > 1 {
                (((i * (GRID_COLS - 1)) as f64) / ((cols - 1) as f64)).round() as u32
            } else {
                0
            };
            *col_index.add(i) = sx;
        }
        for j in 0..rows {
            let sy = if rows > 1 {
                (((j * (GRID_ROWS - 1)) as f64) / ((rows - 1) as f64)).round() as u32
            } else {
                0
            };
            *row_index.add(j) = sy;
        }

        let use_smooth = alpha > 0.0;
        if use_smooth && (smooth_reset != 0 || SMOOTH_COLS != cols as u32) {
            for idx in 0..count {
                *smooth_valid.add(idx) = 0;
            }
            SMOOTH_COLS = cols as u32;
        }

        let mut valid_count: usize = 0;
        for j in 0..rows {
            let sy = *row_index.add(j) as usize;
            let v = (sy * 4) as f64;
            for i in 0..cols {
                let sx = *col_index.add(i) as usize;
                let idx = j * cols + i;
                let src = sy * GRID_COLS + sx;
                let z0 = read_u16_le(depth, src * 2) as f64;
                let ok = z0 != 0.0 && z0 >= min_depth && z0 <= max_depth;
                let mut z = z0;
                if ok && use_smooth && *smooth_valid.add(idx) != 0 {
                    z = if new_frame != 0 {
                        alpha * (*smooth.add(idx) as f64) + (1.0 - alpha) * z
                    } else {
                        *smooth.add(idx) as f64
                    };
                }
                if use_smooth && new_frame != 0 {
                    if ok {
                        *smooth.add(idx) = z as f32;
                        *smooth_valid.add(idx) = 1;
                    } else {
                        *smooth.add(idx) = 0.0;
                        *smooth_valid.add(idx) = 0;
                    }
                }
                if !ok {
                    *valid.add(idx) = 0;
                    *zmm.add(idx) = 0.0;
                    *verts.add(idx * 3) = 0.0;
                    *verts.add(idx * 3 + 1) = 0.0;
                    *verts.add(idx * 3 + 2) = 0.0;
                    *colors.add(idx * 3) = 0;
                    *colors.add(idx * 3 + 1) = 0;
                    *colors.add(idx * 3 + 2) = 0;
                    continue;
                }
                *valid.add(idx) = 1;
                *zmm.add(idx) = z as f32;
                let sx4 = (sx * 4) as f64;
                *verts.add(idx * 3) = (((sx4 - cx) * z) / fx / 1000.0) as f32;
                *verts.add(idx * 3 + 1) = (((v - cy) * z) / fy / 1000.0) as f32;
                *verts.add(idx * 3 + 2) = (z / 1000.0) as f32;
                let src_rgb = src * 3;
                *colors.add(idx * 3) = *rgb.add(src_rgb);
                *colors.add(idx * 3 + 1) = *rgb.add(src_rgb + 1);
                *colors.add(idx * 3 + 2) = *rgb.add(src_rgb + 2);
                valid_count += 1;
            }
        }

        let mut invalid_count: usize = 0;
        for j in 0..rows {
            let row_v = (*row_index.add(j) * 4) as f64;
            for i in 0..cols {
                let idx = j * cols + i;
                if *valid.add(idx) != 0 {
                    continue;
                }
                let mut pz = 0.0f32;
                'search: for r in 1..=INVALID_SEARCH_RADIUS {
                    let jj = j as i32;
                    let ii = i as i32;
                    let y0 = (jj - r).max(0) as usize;
                    let y1 = (jj + r).min(rows as i32 - 1) as usize;
                    let x0 = (ii - r).max(0) as usize;
                    let x1 = (ii + r).min(cols as i32 - 1) as usize;
                    for yy in y0..=y1 {
                        for xx in x0..=x1 {
                            if (yy as i32 - jj).abs() != r && (xx as i32 - ii).abs() != r {
                                continue;
                            }
                            let cand = yy * cols + xx;
                            if *valid.add(cand) != 0 {
                                pz = *zmm.add(cand);
                                break 'search;
                            }
                        }
                    }
                }
                if pz <= 0.0 {
                    continue;
                }
                let pz64 = pz as f64;
                let col_x = *col_index.add(i) as f64;
                *invalid_verts.add(invalid_count * 3) =
                    ((((col_x * 4.0) - cx) * pz64) / fx / 1000.0) as f32;
                *invalid_verts.add(invalid_count * 3 + 1) =
                    (((row_v - cy) * pz64) / fy / 1000.0) as f32;
                *invalid_verts.add(invalid_count * 3 + 2) = (pz64 / 1000.0) as f32;
                invalid_count += 1;
            }
        }

        let mut link_count: usize = 0;
        let push_link = |i0: usize, i1: usize, li: &mut usize| {
            let z0 = *zmm.add(i0) as f64;
            let z1 = *zmm.add(i1) as f64;
            if (z0 - z1).abs() > discontinuity {
                return;
            }
            let ax = *verts.add(i0 * 3) as f64;
            let ay = *verts.add(i0 * 3 + 1) as f64;
            let az = *verts.add(i0 * 3 + 2) as f64;
            let bx = *verts.add(i1 * 3) as f64;
            let by = *verts.add(i1 * 3 + 1) as f64;
            let bz = *verts.add(i1 * 3 + 2) as f64;
            let dx = bx - ax;
            let dy = by - ay;
            let dz = bz - az;
            if (dx * dx + dy * dy + dz * dz).sqrt() * 1000.0 > max_link {
                return;
            }
            *links_a.add(*li) = i0 as i32;
            *links_b.add(*li) = i1 as i32;
            *links_z.add(*li) = ((az + bz) * 0.5) as f32;
            *li += 1;
        };
        for j in 0..rows {
            for i in 0..cols {
                let idx = j * cols + i;
                if *valid.add(idx) == 0 {
                    continue;
                }
                if i + 1 < cols && *valid.add(idx + 1) != 0 {
                    push_link(idx, idx + 1, &mut link_count);
                }
                if j + 1 < rows && *valid.add(idx + cols) != 0 {
                    push_link(idx, idx + cols, &mut link_count);
                }
            }
        }

        let mut mean_x = 0.0f64;
        let mut mean_y = 0.0f64;
        let mut mean_z = 0.0f64;
        let mut zcount: usize = 0;
        for idx in 0..count {
            if *valid.add(idx) == 0 {
                continue;
            }
            mean_x += *verts.add(idx * 3) as f64;
            mean_y += *verts.add(idx * 3 + 1) as f64;
            mean_z += *verts.add(idx * 3 + 2) as f64;
            *sort_buf.add(zcount) = *zmm.add(idx);
            zcount += 1;
        }
        let mean_ptr = std::ptr::addr_of_mut!(MEAN) as *mut f64;
        if zcount > 0 {
            let n = zcount as f64;
            *mean_ptr = mean_x / n;
            *mean_ptr.add(1) = mean_y / n;
            *mean_ptr.add(2) = mean_z / n;
            let slice = std::slice::from_raw_parts_mut(sort_buf, zcount);
            slice.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            MEDIAN_Z = *sort_buf.add(zcount / 2) as f64 / 1000.0;
        } else {
            *mean_ptr = 0.0;
            *mean_ptr.add(1) = 0.0;
            *mean_ptr.add(2) = 2.0;
            MEDIAN_Z = 2.0;
        }
        VALID_COUNT = valid_count as u32;
        INVALID_COUNT = invalid_count as u32;
        link_count as u32
    }
}
