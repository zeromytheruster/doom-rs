//! DOOM Texture and Flat Management.
//! Implements composite wall texture generation from PNAMES and TEXTURE1/TEXTURE2 lumps,
//! as well as 64x64 flat floor/ceiling textures.

use crate::patch::Picture;
use crate::wad::Wad;
use byteorder::{LittleEndian, ReadBytesExt};
use std::collections::HashMap;
use std::io::Cursor;

#[derive(Debug, Clone)]
pub struct Texture {
    pub name: String,
    pub width: usize,
    pub height: usize,
    /// Column-major pixel buffer: data[col * height + row]
    pub data: Vec<u8>,
}

impl Texture {
    #[inline]
    pub fn get_column(&self, col: i32) -> &[u8] {
        let c = col.rem_euclid(self.width as i32) as usize;
        let start = c * self.height;
        &self.data[start..start + self.height]
    }
}

pub struct TextureManager {
    pub textures: HashMap<String, Texture>,
    pub flats: HashMap<String, [u8; 4096]>,
}

impl TextureManager {
    pub fn load(wad: &Wad) -> Result<Self, String> {
        let pnames = Self::load_pnames(wad)?;
        let mut textures = HashMap::new();

        if let Some(tex1_data) = wad.get_lump("TEXTURE1") {
            Self::load_texture_lump(tex1_data, &pnames, wad, &mut textures)?;
        }
        if let Some(tex2_data) = wad.get_lump("TEXTURE2") {
            Self::load_texture_lump(tex2_data, &pnames, wad, &mut textures)?;
        }

        let flats = Self::load_flats(wad);

        Ok(Self { textures, flats })
    }

    fn load_pnames(wad: &Wad) -> Result<Vec<String>, String> {
        let data = wad
            .get_lump("PNAMES")
            .ok_or_else(|| "PNAMES lump not found".to_string())?;

        let mut cur = Cursor::new(data);
        let count = cur.read_u32::<LittleEndian>().map_err(|e| e.to_string())? as usize;

        let mut pnames = Vec::with_capacity(count);
        for _ in 0..count {
            let mut name_bytes = [0u8; 8];
            std::io::Read::read_exact(&mut cur, &mut name_bytes).map_err(|e| e.to_string())?;
            let len = name_bytes.iter().position(|&b| b == 0).unwrap_or(8);
            let name = String::from_utf8_lossy(&name_bytes[..len]).to_uppercase();
            pnames.push(name);
        }

        Ok(pnames)
    }

    fn load_texture_lump(
        data: &[u8],
        pnames: &[String],
        wad: &Wad,
        textures: &mut HashMap<String, Texture>,
    ) -> Result<(), String> {
        let mut cur = Cursor::new(data);
        let num_textures = cur.read_u32::<LittleEndian>().map_err(|e| e.to_string())? as usize;

        let mut offsets = Vec::with_capacity(num_textures);
        for _ in 0..num_textures {
            let offset = cur.read_u32::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            offsets.push(offset);
        }

        for offset in offsets {
            if offset >= data.len() {
                continue;
            }
            let mut tex_cur = Cursor::new(&data[offset..]);

            let mut name_bytes = [0u8; 8];
            std::io::Read::read_exact(&mut tex_cur, &mut name_bytes).map_err(|e| e.to_string())?;
            let len = name_bytes.iter().position(|&b| b == 0).unwrap_or(8);
            let name = String::from_utf8_lossy(&name_bytes[..len]).to_uppercase();

            let _masked = tex_cur
                .read_u32::<LittleEndian>()
                .map_err(|e| e.to_string())?;
            let width = tex_cur
                .read_i16::<LittleEndian>()
                .map_err(|e| e.to_string())? as usize;
            let height = tex_cur
                .read_i16::<LittleEndian>()
                .map_err(|e| e.to_string())? as usize;
            let _col_dir = tex_cur
                .read_u32::<LittleEndian>()
                .map_err(|e| e.to_string())?;
            let patch_count = tex_cur
                .read_i16::<LittleEndian>()
                .map_err(|e| e.to_string())? as usize;

            if width == 0 || height == 0 {
                continue;
            }

            let mut texture_data = vec![0u8; width * height];

            for _ in 0..patch_count {
                let origin_x = tex_cur
                    .read_i16::<LittleEndian>()
                    .map_err(|e| e.to_string())? as i32;
                let origin_y = tex_cur
                    .read_i16::<LittleEndian>()
                    .map_err(|e| e.to_string())? as i32;
                let patch_idx = tex_cur
                    .read_i16::<LittleEndian>()
                    .map_err(|e| e.to_string())? as usize;
                let _stepdir = tex_cur
                    .read_i16::<LittleEndian>()
                    .map_err(|e| e.to_string())?;
                let _colormap = tex_cur
                    .read_i16::<LittleEndian>()
                    .map_err(|e| e.to_string())?;

                if patch_idx >= pnames.len() {
                    continue;
                }
                let patch_name = &pnames[patch_idx];

                if let Some(patch_bytes) = wad.get_lump(patch_name) {
                    if let Ok(pic) = Picture::from_bytes(patch_bytes) {
                        for px in 0..pic.width {
                            let tx = origin_x + px as i32;
                            if tx < 0 || tx >= width as i32 {
                                continue;
                            }
                            let dest_col_start = (tx as usize) * height;

                            for py in 0..pic.height {
                                let ty = origin_y + py as i32;
                                if ty < 0 || ty >= height as i32 {
                                    continue;
                                }
                                if let Some(color) = pic.pixels[py * pic.width + px] {
                                    texture_data[dest_col_start + ty as usize] = color;
                                }
                            }
                        }
                    }
                }
            }

            textures.insert(
                name.clone(),
                Texture {
                    name,
                    width,
                    height,
                    data: texture_data,
                },
            );
        }

        Ok(())
    }

    fn load_flats(wad: &Wad) -> HashMap<String, [u8; 4096]> {
        let mut flats = HashMap::new();

        // Find flats between F_START / F1_START and F_END / F1_END
        let start_idx = wad
            .find_lump_index("F_START")
            .or_else(|| wad.find_lump_index("F1_START"));
        let end_idx = wad
            .find_lump_index("F_END")
            .or_else(|| wad.find_lump_index("F1_END"));

        if let (Some(start), Some(end)) = (start_idx, end_idx) {
            for i in (start + 1)..end {
                let info = wad.get_lump_info(i);
                if info.size == 4096 {
                    let mut flat = [0u8; 4096];
                    flat.copy_from_slice(wad.get_lump_by_index(i));
                    flats.insert(info.name.clone(), flat);
                }
            }
        }

        // Also fallback to any lump whose size is exactly 4096 bytes if referenced
        for lump in &wad.lumps {
            if lump.size == 4096 && !flats.contains_key(&lump.name) {
                let mut flat = [0u8; 4096];
                flat.copy_from_slice(wad.get_lump_by_index(lump.index));
                flats.insert(lump.name.clone(), flat);
            }
        }

        flats
    }

    pub fn get_texture(&self, name: &str) -> Option<&Texture> {
        let name_upper = name.to_uppercase();
        if name_upper == "-" || name_upper.is_empty() {
            None
        } else {
            self.textures.get(&name_upper)
        }
    }

    pub fn get_flat(&self, name: &str) -> Option<&[u8; 4096]> {
        let name_upper = name.to_uppercase();
        self.flats.get(&name_upper)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_textures_and_flats() {
        let path = if std::path::Path::new("DOOM1.WAD").exists() {
            "DOOM1.WAD"
        } else if std::path::Path::new("../DOOM1.WAD").exists() {
            "../DOOM1.WAD"
        } else {
            return;
        };

        let wad = Wad::open(path).expect("Failed to open WAD");
        let tex_mgr = TextureManager::load(&wad).expect("Failed to load textures");

        println!("Loaded textures: {}", tex_mgr.textures.len());
        println!("Loaded flats: {}", tex_mgr.flats.len());

        assert!(
            tex_mgr.textures.len() > 10,
            "Should have loaded textures from TEXTURE1"
        );
        assert!(
            tex_mgr.flats.len() > 10,
            "Should have loaded flats from WAD"
        );

        // Check common E1M1 textures
        assert!(
            tex_mgr.get_texture("STARTAN3").is_some(),
            "STARTAN3 should exist"
        );
        assert!(
            tex_mgr.get_texture("BROWN1").is_some(),
            "BROWN1 should exist"
        );
        assert!(
            tex_mgr.get_flat("FLOOR4_8").is_some(),
            "FLOOR4_8 flat should exist"
        );
    }
}
