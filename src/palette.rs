//! DOOM PLAYPAL and COLORMAP parsing.
//! Provides color palette lookup and light diminishing colormaps.

pub struct Palette {
    // 14 palettes x 256 colors x u32 (0xFF_RR_GG_BB)
    pub colors: Vec<[u32; 256]>,
}

impl Palette {
    pub fn from_playpal(data: &[u8]) -> Result<Self, String> {
        if data.len() < 768 {
            return Err("PLAYPAL lump too small".to_string());
        }

        let num_palettes = data.len() / 768;
        let mut palettes = Vec::with_capacity(num_palettes);

        for pal_idx in 0..num_palettes {
            let offset = pal_idx * 768;
            let mut pal = [0u32; 256];
            for i in 0..256 {
                let r = data[offset + i * 3] as u32;
                let g = data[offset + i * 3 + 1] as u32;
                let b = data[offset + i * 3 + 2] as u32;
                // Minifb uses 0x00RRGGBB or 0xFFRRGGBB
                pal[i] = (0xFF << 24) | (r << 16) | (g << 8) | b;
            }
            palettes.push(pal);
        }

        Ok(Self { colors: palettes })
    }

    #[inline]
    pub fn get_color(&self, palette_idx: usize, color_idx: u8) -> u32 {
        let pal = &self.colors[palette_idx.min(self.colors.len() - 1)];
        pal[color_idx as usize]
    }
}

pub struct Colormap {
    // 34 colormaps x 256 entries
    pub maps: Vec<[u8; 256]>,
}

impl Colormap {
    pub fn from_colormap(data: &[u8]) -> Result<Self, String> {
        if data.len() < 256 {
            return Err("COLORMAP lump too small".to_string());
        }

        let num_maps = data.len() / 256;
        let mut maps = Vec::with_capacity(num_maps);

        for m in 0..num_maps {
            let offset = m * 256;
            let mut map = [0u8; 256];
            map.copy_from_slice(&data[offset..offset + 256]);
            maps.push(map);
        }

        Ok(Self { maps })
    }

    #[inline]
    pub fn shade(&self, light_level: usize, color_idx: u8) -> u8 {
        let idx = light_level.min(self.maps.len() - 1);
        self.maps[idx][color_idx as usize]
    }
}
