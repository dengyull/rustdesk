#[derive(Clone, Copy, Default)]
pub(super) struct Display {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Display {
    pub(super) fn point(self, size: (usize, usize), x: i32, y: i32) -> Option<(i32, i32)> {
        fn axis(start: i32, len: i32, pixels: usize, pos: i32) -> Option<i32> {
            if pos < 0 || pos as usize >= pixels || len <= 0 {
                return None;
            }
            start
                .checked_add((i64::from(pos) * i64::from(len) / i64::try_from(pixels).ok()?) as i32)
        }
        Some((
            axis(self.x, self.width, size.0, x)?,
            axis(self.y, self.height, size.1, y)?,
        ))
    }
}

pub(super) fn rgba(
    raw: &[u8],
    width: usize,
    height: usize,
    align: usize,
    bgra: bool,
) -> Option<Vec<u8>> {
    let row = width.checked_mul(4)?;
    let align = align.max(1);
    let stride = row.checked_add(align - 1)? / align * align;
    if row == 0 || height == 0 || stride.checked_mul(height)? > raw.len() {
        return None;
    }
    let mut pixels = Vec::with_capacity(row * height);
    for line in raw.chunks_exact(stride).take(height) {
        pixels.extend_from_slice(&line[..row]);
    }
    for pixel in pixels.chunks_exact_mut(4) {
        if bgra {
            pixel.swap(0, 2);
        }
        pixel[3] = 255;
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screenshot_pixels_map_to_remote_display() {
        let d = Display {
            x: -800,
            y: 10,
            width: 800,
            height: 600,
        };
        assert_eq!(d.point((1600, 1200), 1599, 1199), Some((-1, 609)));
        assert_eq!(d.point((1600, 1200), 1600, 0), None);
        assert_eq!(d.point((1600, 1200), 0, -1), None);
    }
    #[test]
    fn png_input_strips_padding_and_converts_bgra() {
        let data = [1, 2, 3, 0, 0, 0, 0, 0, 4, 5, 6, 0, 0, 0, 0, 0];
        assert_eq!(
            rgba(&data, 1, 2, 8, true).unwrap(),
            [3, 2, 1, 255, 6, 5, 4, 255]
        );
        assert!(rgba(&data[..8], 1, 2, 8, false).is_none());
    }
}
