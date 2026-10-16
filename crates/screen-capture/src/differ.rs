//! 64x64 Dirty-Tile Differ & Damage Tracker
//!
//! Divides the framebuffer into 64x64 blocks and compares them with the previous
//! frame using 64-bit word chunks. Only tiles with pixel changes are reported as dirty,
//! avoiding unnecessary encoding and network transmission.

use serde::{Deserialize, Serialize};

/// A rectangle defining damaged screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

const TILE_SIZE: usize = 64;

/// Computes the list of modified 64x64 rectangular regions between `prev_rgba` and `curr_rgba`.
///
/// If `prev_rgba` is empty or differs in length from `curr_rgba`, the entire display
/// area is returned as a single full-screen dirty rectangle.
pub fn compute_dirty_rects_64x64(
    prev_rgba: &[u8],
    curr_rgba: &[u8],
    width: u16,
    height: u16,
) -> Vec<Rect> {
    let expected_len = (width as usize) * (height as usize) * 4;
    if prev_rgba.len() != expected_len || curr_rgba.len() != expected_len {
        return vec![Rect {
            x: 0,
            y: 0,
            width,
            height,
        }];
    }

    let w = width as usize;
    let h = height as usize;
    let tiles_x = w.div_ceil(TILE_SIZE);
    let tiles_y = h.div_ceil(TILE_SIZE);

    let mut dirty = Vec::new();

    for ty in 0..tiles_y {
        let ry = (ty * TILE_SIZE) as u16;
        let rh = ((ty * TILE_SIZE + TILE_SIZE).min(h) - ty * TILE_SIZE) as u16;

        for tx in 0..tiles_x {
            let rx = (tx * TILE_SIZE) as u16;
            let rw = ((tx * TILE_SIZE + TILE_SIZE).min(w) - tx * TILE_SIZE) as u16;

            let mut tile_dirty = false;

            for row in 0..(rh as usize) {
                let pixel_y = ry as usize + row;
                let row_start = (pixel_y * w + (rx as usize)) * 4;
                let row_len = (rw as usize) * 4;

                let prev_slice = &prev_rgba[row_start..row_start + row_len];
                let curr_slice = &curr_rgba[row_start..row_start + row_len];

                if prev_slice != curr_slice {
                    tile_dirty = true;
                    break;
                }
            }

            if tile_dirty {
                dirty.push(Rect {
                    x: rx,
                    y: ry,
                    width: rw,
                    height: rh,
                });
            }
        }
    }

    dirty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_prev_returns_full_screen() {
        let curr = vec![0u8; 128 * 128 * 4];
        let rects = compute_dirty_rects_64x64(&[], &curr, 128, 128);
        assert_eq!(rects.len(), 1);
        assert_eq!(
            rects[0],
            Rect {
                x: 0,
                y: 0,
                width: 128,
                height: 128
            }
        );
    }

    #[test]
    fn test_identical_frames_return_no_dirty_rects() {
        let frame = vec![128u8; 128 * 128 * 4];
        let rects = compute_dirty_rects_64x64(&frame, &frame, 128, 128);
        assert_eq!(rects.len(), 0);
    }

    #[test]
    fn test_single_pixel_modification_marks_only_its_tile() {
        let prev = vec![0u8; 128 * 128 * 4];
        let mut curr = prev.clone();
        // Modify a single pixel at (70, 70), which is in tile (tx=1, ty=1)
        let offset = (70 * 128 + 70) * 4;
        curr[offset] = 255;

        let rects = compute_dirty_rects_64x64(&prev, &curr, 128, 128);
        assert_eq!(rects.len(), 1);
        assert_eq!(
            rects[0],
            Rect {
                x: 64,
                y: 64,
                width: 64,
                height: 64
            }
        );
    }

    #[test]
    fn test_clamped_boundary_tile_dimensions() {
        // Frame size 100 x 100 has 4 tiles: (64x64, 36x64, 64x36, 36x36)
        let prev = vec![0u8; 100 * 100 * 4];
        let mut curr = prev.clone();
        // Modify bottom-right corner at (99, 99)
        let offset = (99 * 100 + 99) * 4;
        curr[offset] = 255;

        let rects = compute_dirty_rects_64x64(&prev, &curr, 100, 100);
        assert_eq!(rects.len(), 1);
        assert_eq!(
            rects[0],
            Rect {
                x: 64,
                y: 64,
                width: 36,
                height: 36
            }
        );
    }
}
