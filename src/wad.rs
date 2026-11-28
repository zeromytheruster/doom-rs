//! WAD (Where's All the Data) file parser for DOOM.
//! Handles IWAD and PWAD formats, directories, and lump extraction.

use byteorder::{LittleEndian, ReadBytesExt};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::upper_case_acronyms)]
pub enum WadType {
    IWAD,
    PWAD,
}

#[cfg(test)]
mod tests {
    use super::*;
    use byteorder::{LittleEndian, WriteBytesExt};

    #[test]
    fn rejects_lump_data_outside_the_file() {
        let mut data = b"IWAD".to_vec();
        data.write_u32::<LittleEndian>(1).unwrap();
        data.write_u32::<LittleEndian>(12).unwrap();
        data.write_u32::<LittleEndian>(12).unwrap();
        data.write_u32::<LittleEndian>(64).unwrap();
        data.extend_from_slice(b"BROKEN\0\0");
        assert_eq!(
            Wad::from_bytes(data).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn rejects_overflowing_directory_size_without_allocating_it() {
        let mut data = b"IWAD".to_vec();
        data.write_u32::<LittleEndian>(u32::MAX).unwrap();
        data.write_u32::<LittleEndian>(12).unwrap();
        assert!(Wad::from_bytes(data).is_err());
    }
}

#[derive(Debug, Clone)]
pub struct LumpInfo {
    pub index: usize,
    pub pos: usize,
    pub size: usize,
    pub name: String,
}

#[derive(Debug)]
pub struct Wad {
    pub wad_type: WadType,
    pub lumps: Vec<LumpInfo>,
    pub lump_map: HashMap<String, usize>, // maps uppercase lump name to first index
    pub data: Vec<u8>,
}

impl Wad {
    pub fn open<P: AsRef<Path>>(path: P) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        Self::from_bytes(data)
    }

    pub fn from_bytes(data: Vec<u8>) -> io::Result<Self> {
        if data.len() < 12 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WAD file too small",
            ));
        }

        let id = &data[0..4];
        let wad_type = match id {
            b"IWAD" => WadType::IWAD,
            b"PWAD" => WadType::PWAD,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Invalid WAD signature: {:?}", std::str::from_utf8(id)),
                ));
            }
        };

        let mut cursor = io::Cursor::new(&data[4..12]);
        let numlumps = cursor.read_u32::<LittleEndian>()? as usize;
        let infotableofs = cursor.read_u32::<LittleEndian>()? as usize;
        let directory_size = numlumps.checked_mul(16).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "Lump directory size overflows")
        })?;
        let directory_end = infotableofs.checked_add(directory_size).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Lump directory offset overflows",
            )
        })?;

        if directory_end > data.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Lump directory extends past EOF",
            ));
        }

        let mut lumps = Vec::with_capacity(numlumps);
        let mut lump_map = HashMap::with_capacity(numlumps);

        let mut dir_cursor = io::Cursor::new(&data[infotableofs..directory_end]);

        for i in 0..numlumps {
            let pos = dir_cursor.read_u32::<LittleEndian>()? as usize;
            let size = dir_cursor.read_u32::<LittleEndian>()? as usize;
            let mut name_bytes = [0u8; 8];
            dir_cursor.read_exact(&mut name_bytes)?;

            // Convert 8-byte name, strip trailing nulls / whitespace
            let len = name_bytes.iter().position(|&b| b == 0).unwrap_or(8);
            let name = String::from_utf8_lossy(&name_bytes[..len]).to_uppercase();

            let lump_end = pos.checked_add(size).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Lump {name} range overflows"),
                )
            })?;
            if pos > data.len() || lump_end > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("Lump {name} extends past EOF"),
                ));
            }

            lump_map.entry(name.clone()).or_insert(i);

            lumps.push(LumpInfo {
                index: i,
                pos,
                size,
                name,
            });
        }

        Ok(Self {
            wad_type,
            lumps,
            lump_map,
            data,
        })
    }

    #[inline]
    pub fn find_lump_index(&self, name: &str) -> Option<usize> {
        let name_upper = name.to_uppercase();
        self.lump_map.get(&name_upper).copied()
    }

    pub fn find_lump_after(&self, name: &str, start_index: usize) -> Option<usize> {
        let name_upper = name.to_uppercase();
        self.lumps
            .iter()
            .skip(start_index)
            .position(|l| l.name == name_upper)
            .map(|pos| start_index + pos)
    }

    pub fn get_lump(&self, name: &str) -> Option<&[u8]> {
        let idx = self.find_lump_index(name)?;
        Some(self.get_lump_by_index(idx))
    }

    #[inline]
    pub fn get_lump_by_index(&self, index: usize) -> &[u8] {
        let lump = &self.lumps[index];
        &self.data[lump.pos..lump.pos + lump.size]
    }

    pub fn get_lump_info(&self, index: usize) -> &LumpInfo {
        &self.lumps[index]
    }
}
