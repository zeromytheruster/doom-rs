//! DOOM Picture format (patches, sprites, UI) and Flat textures.

use byteorder::{LittleEndian, ReadBytesExt};
use std::io::Cursor;

#[derive(Debug, Clone)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub left_offset: i16,
    pub top_offset: i16,
    // Column-major or row-major pixels. Option<u8> where None is transparent.
    pub pixels: Vec<Option<u8>>,
}

impl Picture {
    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        if data.len() < 8 {
            return Err("Picture data too small for header".to_string());
        }

        let mut cursor = Cursor::new(data);
        let width = cursor
            .read_u16::<LittleEndian>()
            .map_err(|e| e.to_string())? as usize;
        let height = cursor
            .read_u16::<LittleEndian>()
            .map_err(|e| e.to_string())? as usize;
        let left_offset = cursor
            .read_i16::<LittleEndian>()
            .map_err(|e| e.to_string())?;
        let top_offset = cursor
            .read_i16::<LittleEndian>()
            .map_err(|e| e.to_string())?;

        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err(format!("Invalid picture dimensions: {}x{}", width, height));
        }

        let mut column_offsets = Vec::with_capacity(width);
        for _ in 0..width {
            let offset = cursor
                .read_u32::<LittleEndian>()
                .map_err(|e| e.to_string())? as usize;
            column_offsets.push(offset);
        }

        // Initialize pixel buffer: (height x width), None = transparent
        let mut pixels = vec![None; width * height];

        for (x, &col_offset) in column_offsets.iter().enumerate() {
            if col_offset >= data.len() {
                continue;
            }

            let mut pos = col_offset;
            loop {
                if pos >= data.len() {
                    break;
                }
                let top_delta = data[pos];
                if top_delta == 0xFF {
                    break; // End of column
                }
                pos += 1;
                if pos >= data.len() {
                    break;
                }
                let length = data[pos] as usize;
                pos += 2; // Skip length and 1 unused byte

                for y in 0..length {
                    if pos < data.len() {
                        let actual_y = top_delta as usize + y;
                        if actual_y < height {
                            pixels[actual_y * width + x] = Some(data[pos]);
                        }
                        pos += 1;
                    }
                }
                pos += 1; // Skip 1 trailing unused byte
            }
        }

        Ok(Self {
            width,
            height,
            left_offset,
            top_offset,
            pixels,
        })
    }

    /// Convert picture to 32-bit ARGB framebuffer using a palette
    pub fn to_argb(&self, palette: &[u32; 256]) -> Vec<u32> {
        let mut argb = vec![0u32; self.width * self.height];
        for (i, p) in self.pixels.iter().enumerate() {
            if let Some(color_idx) = p {
                argb[i] = palette[*color_idx as usize];
            } else {
                argb[i] = 0x00000000; // Transparent
            }
        }
        argb
    }
}

/// Flat texture: always 64x64 raw bytes (4096 bytes)
#[derive(Debug, Clone)]
pub struct Flat {
    pub pixels: [u8; 4096],
}

impl Flat {
    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        if data.len() < 4096 {
            return Err("Flat data must be 4096 bytes".to_string());
        }
        let mut pixels = [0u8; 4096];
        pixels.copy_from_slice(&data[0..4096]);
        Ok(Self { pixels })
    }

    #[inline]
    pub fn get_pixel(&self, x: usize, y: usize) -> u8 {
        self.pixels[(y & 63) * 64 + (x & 63)]
    }
}
