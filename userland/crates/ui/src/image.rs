//! Reading and writing picture files.

use std::path::Path;

pub struct Picture {
    pub px: Vec<u32>,
    pub w: i32,
    pub h: i32,
}

/// Anything larger would not fit in the memory of the PCs Candor is for.
const MOST: usize = 60_000_000;

pub fn load(path: &Path) -> Result<Picture, String> {
    from_bytes(&std::fs::read(path).map_err(|e| format!("The file could not be read: {e}"))?)
}

/// The picture that a Windows program or shortcut has in it, for being shown
/// about `size` points wide.
pub fn of_program(path: &Path, size: i32) -> Option<Picture> {
    use candor_core::windows::{picture, Picture as In};
    match picture(path, size.max(1) as u32)? {
        In::Png(b) => png(&b).ok(),
        In::Points(w, h, px) => Some(Picture { px: px.iter().map(|p| crate::canvas::rgba(p & 0xFFFFFF, p >> 24)).collect(), w: w as i32, h: h as i32 }),
    }
}

pub fn from_bytes(data: &[u8]) -> Result<Picture, String> {
    if data.starts_with(b"\x89PNG") {
        png(data)
    } else if data.starts_with(&[0xff, 0xd8]) {
        jpeg(data)
    } else {
        Err("Candor can open PNG and JPEG pictures. This is something else.".into())
    }
}

fn too_big(w: usize, h: usize) -> Result<(), String> {
    if w.saturating_mul(h) > MOST {
        return Err(format!("This picture is {w} by {h}, too large to open."));
    }
    Ok(())
}

fn png(data: &[u8]) -> Result<Picture, String> {
    let damaged = |_| "The picture is damaged.".to_string();
    let mut d = png::Decoder::new(std::io::Cursor::new(data));
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = d.read_info().map_err(damaged)?;
    let (w, h) = (r.info().width as usize, r.info().height as usize);
    too_big(w, h)?;
    let mut buf = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).map_err(damaged)?;
    let n = info.color_type.samples();
    let px = buf
        .chunks_exact(n)
        .take(w * h)
        .map(|p| {
            let (r, g, b, a) = if n == 2 { (p[0], p[0], p[0], p[1]) } else { (p[0], p[1], p[2], p[3]) };
            crate::canvas::rgba((r as u32) << 16 | (g as u32) << 8 | b as u32, a as u32)
        })
        .collect();
    Ok(Picture { px, w: w as i32, h: h as i32 })
}

fn jpeg(data: &[u8]) -> Result<Picture, String> {
    use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};
    let damaged = |_| "The picture is damaged.".to_string();
    let opt = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(data, opt);
    d.decode_headers().map_err(damaged)?;
    let (w, h) = d.dimensions().ok_or("The picture is damaged.")?;
    too_big(w as usize, h as usize)?;
    let buf = d.decode().map_err(damaged)?;
    let px = buf.chunks_exact(3).map(|p| 0xff00_0000 | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect();
    Ok(Picture { px, w: w as i32, h: h as i32 })
}

pub fn encode_png(px: &[u32], w: i32, h: i32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w as u32, h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    let rgb: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let mut wr = e.write_header().expect("png");
    wr.write_image_data(&rgb).expect("png");
    wr.finish().expect("png");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_round_trip_and_rubbish() {
        let px: Vec<u32> = (0..12).map(|i| 0xff00_0000 | i * 0x050a0f).collect();
        let p = png(&encode_png(&px, 4, 3)).unwrap();
        assert_eq!((p.w, p.h, p.px), (4, 3, px));
        assert!(png(b"\x89PNG not really").is_err());
        assert!(jpeg(&[0xff, 0xd8, 1, 2, 3]).is_err());
    }
}
