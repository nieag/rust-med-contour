use std::io::Cursor;

use image::{ImageFormat, RgbaImage};

use med_core::{MedError, Result};

/// Encodes an RGBA8 buffer (`w * h * 4`) to PNG bytes.
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let img = RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| MedError::Render("invalid RGBA buffer dimensions for PNG".into()))?;
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(|e| MedError::Render(format!("PNG encode failed: {e}")))?;
    Ok(out)
}

/// Stitches equal-sized RGBA panels into a `cols x rows` contact sheet with a dark border.
pub fn compose_grid_rgba(
    panels: &[(&[u8], u32, u32)],
    cols: usize,
    gap: u32,
) -> (u32, u32, Vec<u8>) {
    if panels.is_empty() || cols == 0 {
        return (1, 1, vec![11, 15, 20, 255]);
    }
    let pw = panels[0].1;
    let ph = panels[0].2;
    let rows = panels.len().div_ceil(cols);
    let total_w = cols as u32 * pw + (cols as u32 + 1) * gap;
    let total_h = rows as u32 * ph + (rows as u32 + 1) * gap;
    let mut out = vec![0u8; (total_w * total_h * 4) as usize];
    for px in out.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[11, 15, 20, 255]);
    }

    for (idx, (src, w, h)) in panels.iter().enumerate() {
        let col = (idx % cols) as u32;
        let row = (idx / cols) as u32;
        let ox = gap + col * (pw + gap);
        let oy = gap + row * (ph + gap);
        let copy_w = (*w).min(pw);
        let copy_h = (*h).min(ph);
        for y in 0..copy_h {
            let s_off = (y * *w * 4) as usize;
            let d_off = (((oy + y) * total_w + ox) * 4) as usize;
            let bytes = (copy_w * 4) as usize;
            if s_off + bytes <= src.len() && d_off + bytes <= out.len() {
                out[d_off..d_off + bytes].copy_from_slice(&src[s_off..s_off + bytes]);
            }
        }
    }
    (total_w, total_h, out)
}

/// Mutable view over an RGBA8 pixel buffer for HUD overlay stamping.
#[derive(Debug)]
pub struct RgbaCanvas<'a> {
    pub pixels: &'a mut [u8],
    pub width: u32,
    pub height: u32,
}

/// Visual styling for stamped pill badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadgeStyle {
    pub fg: [u8; 4],
    pub bg: [u8; 4],
    pub scale: u32,
}

/// Stamps a filled pill badge + crisp bitmap text onto an RGBA buffer.
pub fn stamp_badge(canvas: &mut RgbaCanvas<'_>, x: u32, y: u32, text: &str, style: BadgeStyle) {
    let s = style.scale.max(1);
    let text_w = (text.len() as u32) * 6 * s;
    let pad_x = 5 * s;
    let pad_y = 3 * s;
    let box_w = text_w + pad_x * 2;
    let box_h = 7 * s + pad_y * 2;
    fill_rect_alpha(canvas, [x, y, box_w, box_h], style.bg);
    stamp_text(canvas, x + pad_x, y + pad_y, text, style.fg, s);
}

/// Draws crisp 5x7 ASCII bitmap text onto an RGBA buffer.
pub fn stamp_text(
    canvas: &mut RgbaCanvas<'_>,
    x: u32,
    y: u32,
    text: &str,
    color: [u8; 4],
    scale: u32,
) {
    let s = scale.max(1);
    for (ci, ch) in text.chars().enumerate() {
        let glyph = glyph_5x7(ch);
        let gx = x + (ci as u32) * 6 * s;
        for (row, &bits) in glyph.iter().enumerate() {
            for col in 0..5u32 {
                if (bits >> (4 - col)) & 1 == 1 {
                    fill_rect_alpha(canvas, [gx + col * s, y + (row as u32) * s, s, s], color);
                }
            }
        }
    }
}

fn fill_rect_alpha(canvas: &mut RgbaCanvas<'_>, rect: [u32; 4], color: [u8; 4]) {
    let [x, y, w, h] = rect;
    let a = color[3] as f32 / 255.0;
    let x_end = (x + w).min(canvas.width);
    let y_end = (y + h).min(canvas.height);
    for py in y..y_end {
        for px in x..x_end {
            let idx = ((py * canvas.width + px) * 4) as usize;
            if idx + 3 < canvas.pixels.len() {
                for (c, &src_byte) in color.iter().enumerate().take(3) {
                    let dst = canvas.pixels[idx + c] as f32;
                    let src = src_byte as f32;
                    canvas.pixels[idx + c] = (src * a + dst * (1.0 - a)).round() as u8;
                }
                canvas.pixels[idx + 3] = 255;
            }
        }
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0E],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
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
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '>' => [0x10, 0x08, 0x04, 0x02, 0x04, 0x08, 0x10],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        _ => [0x00; 7],
    }
}
