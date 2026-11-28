//! DOOM Map lump parser (E1M1, MAP01, etc.)
//! Parses vertices, linedefs, sidedefs, sectors, nodes, subsectors, segs, and things.

use crate::math::point_on_side;
use crate::wad::Wad;
use byteorder::{LittleEndian, ReadBytesExt};
use std::io::Cursor;

#[derive(Debug, Clone, Copy)]
pub struct Vertex {
    pub x: i16,
    pub y: i16,
}

#[derive(Debug, Clone)]
pub struct LineDef {
    pub v1: usize,
    pub v2: usize,
    pub flags: u16,
    pub special: u16,
    pub tag: i16,
    pub front_sidedef: Option<usize>,
    pub back_sidedef: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct SideDef {
    pub texture_offset: i16,
    pub row_offset: i16,
    pub top_texture: String,
    pub bottom_texture: String,
    pub mid_texture: String,
    pub sector: usize,
}

#[derive(Debug, Clone)]
pub struct Sector {
    pub floor_height: i16,
    pub ceiling_height: i16,
    pub floor_pic: String,
    pub ceiling_pic: String,
    pub light_level: i16,
    pub special: i16,
    pub tag: i16,
}

#[derive(Debug, Clone)]
pub struct Seg {
    pub v1: usize,
    pub v2: usize,
    pub angle: i16,
    pub linedef: usize,
    pub side: usize, // 0 = front, 1 = back
    pub offset: i16,
}

#[derive(Debug, Clone)]
pub struct SubSector {
    pub num_segs: usize,
    pub first_seg: usize,
    pub sector: usize,
}

#[derive(Debug, Clone)]
pub struct BBox {
    pub top: i16,
    pub bottom: i16,
    pub left: i16,
    pub right: i16,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub x: i16,
    pub y: i16,
    pub dx: i16,
    pub dy: i16,
    pub bbox: [BBox; 2],    // [0] = right child, [1] = left child
    pub children: [u16; 2], // if bit 15 (0x8000) is set, subsector = child & 0x7FFF
}

impl Node {
    pub const SUBSECTOR_FLAG: u16 = 0x8000;

    #[inline]
    pub fn is_subsector(&self, child_idx: usize) -> bool {
        (self.children[child_idx] & Self::SUBSECTOR_FLAG) != 0
    }

    #[inline]
    pub fn get_subsector_idx(&self, child_idx: usize) -> usize {
        (self.children[child_idx] & !Self::SUBSECTOR_FLAG) as usize
    }

    #[inline]
    pub fn get_node_idx(&self, child_idx: usize) -> usize {
        self.children[child_idx] as usize
    }
}

#[derive(Debug, Clone)]
pub struct Thing {
    pub x: i16,
    pub y: i16,
    pub angle: i16,
    pub kind: u16,
    pub flags: u16,
}

#[derive(Debug)]
pub struct Map {
    pub name: String,
    pub vertices: Vec<Vertex>,
    pub linedefs: Vec<LineDef>,
    pub sidedefs: Vec<SideDef>,
    pub sectors: Vec<Sector>,
    pub segs: Vec<Seg>,
    pub subsectors: Vec<SubSector>,
    pub nodes: Vec<Node>,
    pub things: Vec<Thing>,
}

fn parse_string8(bytes: &[u8]) -> String {
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..len]).trim().to_uppercase()
}

impl Map {
    /// Returns whether the player is close enough to an episode or secret exit line.
    pub fn nearby_exit(&self, x: f64, y: f64, radius: f64) -> Option<bool> {
        let radius_sq = radius * radius;
        self.linedefs.iter().find_map(|line| {
            let secret = match line.special {
                11 => false,
                51 => true,
                _ => return None,
            };
            let (a, b) = (self.vertices.get(line.v1)?, self.vertices.get(line.v2)?);
            let (ax, ay) = (a.x as f64, a.y as f64);
            let (dx, dy) = (b.x as f64 - ax, b.y as f64 - ay);
            let len_sq = dx * dx + dy * dy;
            let t = if len_sq == 0.0 {
                0.0
            } else {
                (((x - ax) * dx + (y - ay) * dy) / len_sq).clamp(0.0, 1.0)
            };
            let ex = x - (ax + t * dx);
            let ey = y - (ay + t * dy);
            (ex * ex + ey * ey <= radius_sq).then_some(secret)
        })
    }

    pub fn sector_at(&self, x: f64, y: f64) -> Option<&Sector> {
        if self.nodes.is_empty() {
            return self
                .subsectors
                .first()
                .and_then(|sub| self.sectors.get(sub.sector));
        }
        let mut node_idx = self.nodes.len() - 1;
        for _ in 0..=self.nodes.len() {
            let node = self.nodes.get(node_idx)?;
            let side = point_on_side(
                x,
                y,
                node.x as f64,
                node.y as f64,
                node.dx as f64,
                node.dy as f64,
            );
            if node.is_subsector(side) {
                let subsector = self.subsectors.get(node.get_subsector_idx(side))?;
                return self.sectors.get(subsector.sector);
            }
            node_idx = node.get_node_idx(side);
        }
        None
    }

    fn validate_record_size(name: &str, actual: usize, record: usize) -> Result<(), String> {
        if !actual.is_multiple_of(record) {
            return Err(format!(
                "Map lump {name} has invalid size {actual} (expected records of {record} bytes)"
            ));
        }
        Ok(())
    }

    fn line_opening(&self, line: &LineDef) -> Option<(i32, i32, i32)> {
        if line.flags & 0x0001 != 0 {
            return None;
        }
        let (front_idx, back_idx) = (line.front_sidedef?, line.back_sidedef?);
        let front = self.sectors.get(self.sidedefs.get(front_idx)?.sector)?;
        let back = self.sectors.get(self.sidedefs.get(back_idx)?.sector)?;
        Some((
            (front.floor_height as i32).max(back.floor_height as i32),
            (front.ceiling_height as i32).min(back.ceiling_height as i32),
            (front.floor_height as i32 - back.floor_height as i32).abs(),
        ))
    }

    pub fn has_line_of_sight(&self, x1: f64, y1: f64, x2: f64, y2: f64) -> bool {
        let rx = x2 - x1;
        let ry = y2 - y1;
        self.linedefs.iter().all(|line| {
            let blocks_sight = !matches!(self.line_opening(line), Some((floor, ceiling, _)) if ceiling - floor >= 56);
            if !blocks_sight {
                return true;
            }
            let (Some(a), Some(b)) = (self.vertices.get(line.v1), self.vertices.get(line.v2))
            else {
                return false;
            };
            let sx = b.x as f64 - a.x as f64;
            let sy = b.y as f64 - a.y as f64;
            let denom = rx * sy - ry * sx;
            if denom.abs() < 1e-8 {
                return true;
            }
            let qx = a.x as f64 - x1;
            let qy = a.y as f64 - y1;
            let t = (qx * sy - qy * sx) / denom;
            let u = (qx * ry - qy * rx) / denom;
            !(t > 0.01 && t < 0.99 && (0.0..=1.0).contains(&u))
        })
    }

    /// Returns whether a circular player footprint can occupy this world position.
    pub fn can_occupy(&self, x: f64, y: f64, radius: f64) -> bool {
        self.linedefs.iter().all(|line| {
            // Fit through portals only when there is room for the player and
            // the floor step is small enough to climb.
            if matches!(self.line_opening(line), Some((floor, ceiling, step)) if ceiling - floor >= 56 && step <= 24) {
                return true;
            }

            let Some(v1) = self.vertices.get(line.v1) else {
                return false;
            };
            let Some(v2) = self.vertices.get(line.v2) else {
                return false;
            };
            let (ax, ay) = (v1.x as f64, v1.y as f64);
            let (dx, dy) = (v2.x as f64 - ax, v2.y as f64 - ay);
            let length_sq = dx * dx + dy * dy;
            let t = if length_sq == 0.0 {
                0.0
            } else {
                (((x - ax) * dx + (y - ay) * dy) / length_sq).clamp(0.0, 1.0)
            };
            let nearest_x = ax + t * dx;
            let nearest_y = ay + t * dy;
            let offset_x = x - nearest_x;
            let offset_y = y - nearest_y;
            offset_x * offset_x + offset_y * offset_y >= radius * radius
        })
    }

    pub fn load(wad: &Wad, map_name: &str) -> Result<Self, String> {
        let map_idx = wad
            .find_lump_index(map_name)
            .ok_or_else(|| format!("Map {} not found in WAD", map_name))?;

        // Doom stores these eight fixed-format map lumps after the marker.
        let expected = [
            "THINGS", "LINEDEFS", "SIDEDEFS", "VERTEXES", "SEGS", "SSECTORS", "NODES", "SECTORS",
        ];
        let mut indices = [0usize; 8];
        for (offset, expected_name) in expected.iter().enumerate() {
            let index = map_idx
                .checked_add(offset + 1)
                .ok_or("Map lump index overflow")?;
            let lump = wad
                .lumps
                .get(index)
                .ok_or_else(|| format!("Map {map_name} is missing lump {expected_name}"))?;
            if lump.name != *expected_name {
                return Err(format!(
                    "Map {map_name} expected {expected_name} after its marker, found {}",
                    lump.name
                ));
            }
            indices[offset] = index;
        }
        let [things_idx, linedefs_idx, sidedefs_idx, vertexes_idx, segs_idx, ssectors_idx, nodes_idx, sectors_idx] =
            indices;

        // Parse Things
        let things_data = wad.get_lump_by_index(things_idx);
        Self::validate_record_size("THINGS", things_data.len(), 10)?;
        let mut things = Vec::with_capacity(things_data.len() / 10);
        let mut cur = Cursor::new(things_data);
        while cur.position() + 10 <= things_data.len() as u64 {
            let x = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let y = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let angle = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let kind = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
            let flags = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
            things.push(Thing {
                x,
                y,
                angle,
                kind,
                flags,
            });
        }

        // Parse Vertices
        let v_data = wad.get_lump_by_index(vertexes_idx);
        Self::validate_record_size("VERTEXES", v_data.len(), 4)?;
        let mut vertices = Vec::with_capacity(v_data.len() / 4);
        let mut cur = Cursor::new(v_data);
        while cur.position() + 4 <= v_data.len() as u64 {
            let x = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let y = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            vertices.push(Vertex { x, y });
        }

        // Parse Sectors
        let sec_data = wad.get_lump_by_index(sectors_idx);
        Self::validate_record_size("SECTORS", sec_data.len(), 26)?;
        let mut sectors = Vec::with_capacity(sec_data.len() / 26);
        let mut cur = Cursor::new(sec_data);
        while cur.position() + 26 <= sec_data.len() as u64 {
            let floor_height = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let ceiling_height = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let mut fpic = [0u8; 8];
            let mut cpic = [0u8; 8];
            std::io::Read::read_exact(&mut cur, &mut fpic).map_err(|e| e.to_string())?;
            std::io::Read::read_exact(&mut cur, &mut cpic).map_err(|e| e.to_string())?;
            let light_level = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let special = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let tag = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;

            sectors.push(Sector {
                floor_height,
                ceiling_height,
                floor_pic: parse_string8(&fpic),
                ceiling_pic: parse_string8(&cpic),
                light_level,
                special,
                tag,
            });
        }

        // Parse Sidedefs
        let side_data = wad.get_lump_by_index(sidedefs_idx);
        Self::validate_record_size("SIDEDEFS", side_data.len(), 30)?;
        let mut sidedefs = Vec::with_capacity(side_data.len() / 30);
        let mut cur = Cursor::new(side_data);
        while cur.position() + 30 <= side_data.len() as u64 {
            let texture_offset = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let row_offset = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let mut top = [0u8; 8];
            let mut bot = [0u8; 8];
            let mut mid = [0u8; 8];
            std::io::Read::read_exact(&mut cur, &mut top).map_err(|e| e.to_string())?;
            std::io::Read::read_exact(&mut cur, &mut bot).map_err(|e| e.to_string())?;
            std::io::Read::read_exact(&mut cur, &mut mid).map_err(|e| e.to_string())?;
            let sector = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;

            sidedefs.push(SideDef {
                texture_offset,
                row_offset,
                top_texture: parse_string8(&top),
                bottom_texture: parse_string8(&bot),
                mid_texture: parse_string8(&mid),
                sector,
            });
        }

        // Parse Linedefs
        let line_data = wad.get_lump_by_index(linedefs_idx);
        Self::validate_record_size("LINEDEFS", line_data.len(), 14)?;
        let mut linedefs = Vec::with_capacity(line_data.len() / 14);
        let mut cur = Cursor::new(line_data);
        while cur.position() + 14 <= line_data.len() as u64 {
            let v1 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            let v2 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            let flags = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
            let special = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
            let tag = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let s1 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
            let s2 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;

            linedefs.push(LineDef {
                v1,
                v2,
                flags,
                special,
                tag,
                front_sidedef: if s1 != 0xFFFF {
                    Some(s1 as usize)
                } else {
                    None
                },
                back_sidedef: if s2 != 0xFFFF {
                    Some(s2 as usize)
                } else {
                    None
                },
            });
        }

        for (line_idx, line) in linedefs.iter().enumerate() {
            if line.v1 >= vertices.len() || line.v2 >= vertices.len() {
                return Err(format!("Linedef {line_idx} references a missing vertex"));
            }
            for side_idx in [line.front_sidedef, line.back_sidedef]
                .into_iter()
                .flatten()
            {
                let side = sidedefs.get(side_idx).ok_or_else(|| {
                    format!("Linedef {line_idx} references missing sidedef {side_idx}")
                })?;
                if side.sector >= sectors.len() {
                    return Err(format!(
                        "Sidedef {side_idx} references missing sector {}",
                        side.sector
                    ));
                }
            }
        }

        // Parse Segs
        let seg_data = wad.get_lump_by_index(segs_idx);
        Self::validate_record_size("SEGS", seg_data.len(), 12)?;
        let mut segs = Vec::with_capacity(seg_data.len() / 12);
        let mut cur = Cursor::new(seg_data);
        while cur.position() + 12 <= seg_data.len() as u64 {
            let v1 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            let v2 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            let angle = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let linedef = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            let side = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            let offset = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;

            segs.push(Seg {
                v1,
                v2,
                angle,
                linedef,
                side,
                offset,
            });
        }

        for (seg_idx, seg) in segs.iter().enumerate() {
            if seg.v1 >= vertices.len() || seg.v2 >= vertices.len() {
                return Err(format!("Seg {seg_idx} references a missing vertex"));
            }
            let line = linedefs.get(seg.linedef).ok_or_else(|| {
                format!("Seg {seg_idx} references missing linedef {}", seg.linedef)
            })?;
            let side_idx = match seg.side {
                0 => line.front_sidedef,
                1 => line.back_sidedef,
                _ => return Err(format!("Seg {seg_idx} has invalid side {}", seg.side)),
            };
            if side_idx.and_then(|idx| sidedefs.get(idx)).is_none() {
                return Err(format!("Seg {seg_idx} references a missing sidedef"));
            }
        }

        // Parse Subsectors
        let ssec_data = wad.get_lump_by_index(ssectors_idx);
        Self::validate_record_size("SSECTORS", ssec_data.len(), 4)?;
        let mut subsectors = Vec::with_capacity(ssec_data.len() / 4);
        let mut cur = Cursor::new(ssec_data);
        while cur.position() + 4 <= ssec_data.len() as u64 {
            let num_segs = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            let first_seg = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())? as usize;
            let end_seg = first_seg
                .checked_add(num_segs)
                .ok_or("Subsector seg range overflow")?;
            if num_segs == 0 || end_seg > segs.len() {
                return Err(format!(
                    "Subsector has invalid seg range {first_seg}..{end_seg}"
                ));
            }
            let seg = &segs[first_seg];
            let line = &linedefs[seg.linedef];
            let side_idx = if seg.side == 0 {
                line.front_sidedef
            } else {
                line.back_sidedef
            };
            let sector = side_idx
                .and_then(|idx| sidedefs.get(idx).map(|s| s.sector))
                .ok_or_else(|| "Subsector's first seg has no valid sector".to_string())?;
            subsectors.push(SubSector {
                num_segs,
                first_seg,
                sector,
            });
        }

        // Parse Nodes
        let node_data = wad.get_lump_by_index(nodes_idx);
        Self::validate_record_size("NODES", node_data.len(), 28)?;
        let mut nodes = Vec::with_capacity(node_data.len() / 28);
        let mut cur = Cursor::new(node_data);
        while cur.position() + 28 <= node_data.len() as u64 {
            let x = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let y = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let dx = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            let dy = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;

            let mut bbox = [
                BBox {
                    top: 0,
                    bottom: 0,
                    left: 0,
                    right: 0,
                },
                BBox {
                    top: 0,
                    bottom: 0,
                    left: 0,
                    right: 0,
                },
            ];

            for bounds in &mut bbox {
                bounds.top = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
                bounds.bottom = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
                bounds.left = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
                bounds.right = cur.read_i16::<LittleEndian>().map_err(|e| e.to_string())?;
            }

            let child0 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;
            let child1 = cur.read_u16::<LittleEndian>().map_err(|e| e.to_string())?;

            nodes.push(Node {
                x,
                y,
                dx,
                dy,
                bbox,
                children: [child0, child1],
            });
        }

        for (node_idx, node) in nodes.iter().enumerate() {
            for child in 0..2 {
                let child_idx = (node.children[child] & !Node::SUBSECTOR_FLAG) as usize;
                if node.is_subsector(child) {
                    if child_idx >= subsectors.len() {
                        return Err(format!(
                            "Node {node_idx} references missing subsector {child_idx}"
                        ));
                    }
                } else if child_idx >= node_idx {
                    return Err(format!(
                        "Node {node_idx} has invalid child node {child_idx}"
                    ));
                }
            }
        }

        Ok(Self {
            name: map_name.to_string(),
            vertices,
            linedefs,
            sidedefs,
            sectors,
            segs,
            subsectors,
            nodes,
            things,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byteorder::{LittleEndian, WriteBytesExt};

    fn e1m1() -> Map {
        let path = if std::path::Path::new("DOOM1.WAD").exists() {
            "DOOM1.WAD"
        } else {
            "../DOOM1.WAD"
        };
        Map::load(&Wad::open(path).expect("open test WAD"), "E1M1").expect("load E1M1")
    }

    #[test]
    fn all_episode_maps_load_with_valid_bsp_references() {
        let path = if std::path::Path::new("DOOM1.WAD").exists() {
            "DOOM1.WAD"
        } else {
            "../DOOM1.WAD"
        };
        let wad = Wad::open(path).expect("open test WAD");
        for episode_map in 1..=9 {
            let name = format!("E1M{episode_map}");
            let map =
                Map::load(&wad, &name).unwrap_or_else(|e| panic!("{name} failed to load: {e}"));
            if episode_map != 8 {
                assert!(
                    map.linedefs.iter().any(|line| line.special == 11),
                    "{name} has no normal exit"
                );
            }
            if episode_map == 3 {
                assert!(
                    map.linedefs.iter().any(|line| line.special == 51),
                    "E1M3 has no secret exit"
                );
            }
        }
    }

    #[test]
    fn incomplete_map_returns_an_error_instead_of_panicking() {
        let mut data = b"IWAD".to_vec();
        data.write_u32::<LittleEndian>(1).unwrap();
        data.write_u32::<LittleEndian>(12).unwrap();
        data.write_u32::<LittleEndian>(12).unwrap();
        data.write_u32::<LittleEndian>(0).unwrap();
        data.extend_from_slice(b"E1M1\0\0\0\0");
        let wad = Wad::from_bytes(data).unwrap();
        assert!(Map::load(&wad, "E1M1")
            .unwrap_err()
            .contains("missing lump THINGS"));
    }

    fn crosses(map: &Map, line: &LineDef) -> ((f64, f64), (f64, f64), (f64, f64)) {
        let a = map.vertices[line.v1];
        let b = map.vertices[line.v2];
        let dx = b.x as f64 - a.x as f64;
        let dy = b.y as f64 - a.y as f64;
        let length = dx.hypot(dy);
        let mid = (
            (a.x as f64 + b.x as f64) / 2.0,
            (a.y as f64 + b.y as f64) / 2.0,
        );
        let normal = (-dy / length, dx / length);
        (
            (mid.0 - normal.0 * 48.0, mid.1 - normal.1 * 48.0),
            (mid.0 + normal.0 * 48.0, mid.1 + normal.1 * 48.0),
            mid,
        )
    }

    #[test]
    fn solid_walls_block_sight_and_movement() {
        let map = e1m1();
        let line = map
            .linedefs
            .iter()
            .find(|line| {
                if line.back_sidedef.is_some() {
                    return false;
                }
                let a = map.vertices[line.v1];
                let b = map.vertices[line.v2];
                (b.x as f64 - a.x as f64).hypot(b.y as f64 - a.y as f64) > 128.0
            })
            .expect("E1M1 has a long solid wall");
        let (from, to, mid) = crosses(&map, line);
        assert!(!map.has_line_of_sight(from.0, from.1, to.0, to.1));
        assert!(!map.can_occupy(mid.0, mid.1, 16.0));
    }

    #[test]
    fn closed_portals_block_sight_and_movement() {
        let map = e1m1();
        let line = map
            .linedefs
            .iter()
            .find(|line| match map.line_opening(line) {
                Some((floor, ceiling, _)) => ceiling - floor < 56,
                None => line.back_sidedef.is_some(),
            })
            .expect("E1M1 has a closed two-sided portal");
        let (from, to, mid) = crosses(&map, line);
        assert!(!map.has_line_of_sight(from.0, from.1, to.0, to.1));
        assert!(!map.can_occupy(mid.0, mid.1, 16.0));
    }
}
