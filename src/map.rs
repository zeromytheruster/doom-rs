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
    pub base_light: i16,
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

/// Result of pressing the Use key in front of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseResult {
    Nothing,
    Used,
    Locked { color: KeyColor },
    Exit { secret: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyColor {
    Blue,
    Yellow,
    Red,
}

impl KeyColor {
    pub fn label(self) -> &'static str {
        match self {
            KeyColor::Blue => "BLUE",
            KeyColor::Yellow => "YELLOW",
            KeyColor::Red => "RED",
        }
    }
}

/// Keycards and skull keys share the same access rights.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Keys {
    pub blue: bool,
    pub yellow: bool,
    pub red: bool,
}

impl Keys {
    pub fn has(self, color: KeyColor) -> bool {
        match color {
            KeyColor::Blue => self.blue,
            KeyColor::Yellow => self.yellow,
            KeyColor::Red => self.red,
        }
    }

    pub fn grant(&mut self, color: KeyColor) {
        match color {
            KeyColor::Blue => self.blue = true,
            KeyColor::Yellow => self.yellow = true,
            KeyColor::Red => self.red = true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DoorState {
    Opening,
    Waiting,
    Closing,
}

#[derive(Debug, Clone)]
struct Door {
    sector: usize,
    state: DoorState,
    target: i32,
    speed: i32,
    wait_left: u32,
    stay_open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FloorState {
    Moving,
    Waiting,
}

#[derive(Debug, Clone)]
struct FloorMove {
    sector: usize,
    state: FloorState,
    target: i32,
    high: i32,
    low: i32,
    speed: i32,
    direction: i32,
    wait: u32,
    wait_left: u32,
    cycling: bool,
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
    pub ticks: u32,
    pub secrets_found: u32,
    pub secrets_total: u32,
    exit_request: Option<bool>,
    doors: Vec<Door>,
    floor_moves: Vec<FloorMove>,
    boss_triggered: bool,
}

fn parse_string8(bytes: &[u8]) -> String {
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..len]).trim().to_uppercase()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SpecialOutcome {
    Ignored,
    Activated,
    Exit { secret: bool },
    Teleport { x: f64, y: f64, angle: f64 },
}

fn is_manual_door_special(special: u16) -> bool {
    matches!(special, 1 | 26 | 27 | 28 | 31 | 32 | 33 | 34 | 117 | 118)
}

/// Locked doors keep working like normal doors once the right key is held.
fn required_key(special: u16) -> Option<KeyColor> {
    match special {
        26 | 32 | 99 | 133 => Some(KeyColor::Blue),
        27 | 34 | 136 | 137 => Some(KeyColor::Yellow),
        28 | 33 | 134 | 135 => Some(KeyColor::Red),
        _ => None,
    }
}

/// Doom's "retrigger" line specials keep firing every time they are crossed.
fn is_repeatable_special(special: u16) -> bool {
    (72..=141).contains(&special)
}

fn is_cross_special(special: u16) -> bool {
    matches!(
        special,
        2 | 3
            | 4
            | 5
            | 8
            | 10
            | 19
            | 22
            | 30
            | 36
            | 37
            | 38
            | 39
            | 40
            | 52
            | 53
            | 55
            | 56
            | 58
            | 59
            | 62
            | 66
            | 67
            | 68
            | 69
            | 70
            | 71
            | 75
            | 76
            | 82
            | 83
            | 84
            | 86
            | 87
            | 88
            | 90
            | 91
            | 92
            | 93
            | 94
            | 95
            | 97
            | 98
            | 100
            | 105
            | 106
            | 107
            | 108
            | 109
            | 110
            | 119
            | 121
            | 124
            | 128
            | 130
    )
}

fn is_switch_special(special: u16) -> bool {
    matches!(
        special,
        7 | 9
            | 11
            | 14
            | 15
            | 18
            | 20
            | 21
            | 23
            | 29
            | 41
            | 42
            | 43
            | 45
            | 49
            | 50
            | 51
            | 55
            | 60
            | 61
            | 62
            | 63
            | 64
            | 65
            | 66
            | 68
            | 69
            | 70
            | 71
            | 99
            | 102
            | 103
            | 104
            | 108
            | 109
            | 110
            | 111
            | 112
            | 113
            | 114
            | 115
            | 116
            | 121
            | 122
            | 123
            | 127
            | 131
            | 132
            | 133
            | 134
            | 135
            | 136
            | 137
            | 140
    )
}

/// Lines the Use key is allowed to activate. Gun-triggered special 46 is
/// included because hitscan shots do not activate lines in this port yet.
fn is_use_special(special: u16) -> bool {
    is_manual_door_special(special)
        || is_switch_special(special)
        || required_key(special).is_some()
        || special == 46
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

    pub fn sector_index_at(&self, x: f64, y: f64) -> Option<usize> {
        if self.nodes.is_empty() {
            return self.subsectors.first().map(|sub| sub.sector);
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
                return self
                    .subsectors
                    .get(node.get_subsector_idx(side))
                    .map(|sub| sub.sector);
            }
            node_idx = node.get_node_idx(side);
        }
        None
    }

    pub fn sector_at(&self, x: f64, y: f64) -> Option<&Sector> {
        self.sector_index_at(x, y)
            .and_then(|idx| self.sectors.get(idx))
    }

    pub fn sector_special_at(&self, x: f64, y: f64) -> i16 {
        self.sector_at(x, y)
            .map(|sector| sector.special)
            .unwrap_or(0)
    }

    /// Takes a pending walk-over exit trigger, if any. The bool is true for
    /// the secret exit.
    pub fn take_exit_request(&mut self) -> Option<bool> {
        self.exit_request.take()
    }

    fn line_sectors(&self, line: &LineDef) -> (Option<usize>, Option<usize>) {
        let sector_of = |side: Option<usize>| {
            side.and_then(|idx| self.sidedefs.get(idx))
                .map(|side| side.sector)
        };
        (sector_of(line.front_sidedef), sector_of(line.back_sidedef))
    }

    fn surrounding_sectors(&self, sector: usize) -> Vec<usize> {
        let mut result = Vec::new();
        for line in &self.linedefs {
            let (front, back) = self.line_sectors(line);
            let other = if front == Some(sector) {
                back
            } else if back == Some(sector) {
                front
            } else {
                None
            };
            if let Some(other) = other {
                if other != sector && !result.contains(&other) {
                    result.push(other);
                }
            }
        }
        result
    }

    fn tagged_sectors(&self, tag: i16) -> Vec<usize> {
        self.sectors
            .iter()
            .enumerate()
            .filter(|(_, sector)| sector.tag == tag)
            .map(|(idx, _)| idx)
            .collect()
    }

    fn lowest_ceiling_surrounding(&self, sector: usize) -> i32 {
        self.surrounding_sectors(sector)
            .into_iter()
            .filter_map(|idx| self.sectors.get(idx))
            .map(|sec| sec.ceiling_height as i32)
            .min()
            .unwrap_or_else(|| self.sectors[sector].ceiling_height as i32 + 72)
    }

    fn highest_floor_surrounding(&self, sector: usize) -> i32 {
        self.surrounding_sectors(sector)
            .into_iter()
            .filter_map(|idx| self.sectors.get(idx))
            .map(|sec| sec.floor_height as i32)
            .max()
            .unwrap_or(self.sectors[sector].floor_height as i32)
    }

    fn lowest_floor_surrounding(&self, sector: usize) -> i32 {
        self.surrounding_sectors(sector)
            .into_iter()
            .filter_map(|idx| self.sectors.get(idx))
            .map(|sec| sec.floor_height as i32)
            .min()
            .unwrap_or(self.sectors[sector].floor_height as i32)
    }

    fn next_highest_floor(&self, sector: usize, current: i32) -> Option<i32> {
        self.surrounding_sectors(sector)
            .into_iter()
            .filter_map(|idx| self.sectors.get(idx))
            .map(|sec| sec.floor_height as i32)
            .filter(|height| *height > current)
            .min()
    }

    fn sector_has_mover(&self, sector: usize) -> bool {
        self.doors.iter().any(|door| door.sector == sector)
            || self
                .floor_moves
                .iter()
                .any(|movement| movement.sector == sector)
    }

    fn line_action_sector(&self, line_idx: usize) -> Option<usize> {
        let line = self.linedefs.get(line_idx)?;
        let (front, back) = self.line_sectors(line);
        back.or(front)
    }

    fn sectors_for_tag_or_line(&self, tag: i16, line_idx: usize) -> Vec<usize> {
        if tag != 0 {
            let tagged = self.tagged_sectors(tag);
            if !tagged.is_empty() {
                return tagged;
            }
        }
        self.line_action_sector(line_idx).into_iter().collect()
    }

    fn start_door(&mut self, sector: usize, stay_open: bool, blaze: bool) {
        if sector >= self.sectors.len() {
            return;
        }
        if let Some(door) = self.doors.iter_mut().find(|door| door.sector == sector) {
            if stay_open {
                match door.state {
                    DoorState::Closing => door.state = DoorState::Opening,
                    // Using a door again while it waits at the top keeps it
                    // open longer instead of ignoring the press.
                    DoorState::Waiting => door.wait_left = 150,
                    _ => {}
                }
            } else {
                door.state = if door.state == DoorState::Closing {
                    DoorState::Opening
                } else {
                    DoorState::Closing
                };
            }
            if blaze {
                door.speed = 8;
            }
            return;
        }
        let floor = self.sectors[sector].floor_height as i32;
        let current = self.sectors[sector].ceiling_height as i32;
        let target = (self.lowest_ceiling_surrounding(sector) - 4).max(floor + 4);
        if current >= target && stay_open {
            return;
        }
        self.doors.push(Door {
            sector,
            state: if current >= target {
                // Already open: a manual (auto-closing) door should close now
                // instead of waiting at the top.
                DoorState::Closing
            } else {
                DoorState::Opening
            },
            target,
            speed: if blaze { 8 } else { 2 },
            wait_left: 150,
            stay_open,
        });
    }

    fn close_door(&mut self, sector: usize, blaze: bool) {
        if sector >= self.sectors.len() {
            return;
        }
        if let Some(door) = self.doors.iter_mut().find(|door| door.sector == sector) {
            door.state = DoorState::Closing;
            if blaze {
                door.speed = 8;
            }
            return;
        }
        self.doors.push(Door {
            sector,
            state: DoorState::Closing,
            target: self.sectors[sector].ceiling_height as i32,
            speed: if blaze { 8 } else { 2 },
            wait_left: 0,
            stay_open: false,
        });
    }

    fn tagged_doors(&mut self, tag: i16, line_idx: usize, stay_open: bool, blaze: bool) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            self.start_door(sector, stay_open, blaze);
        }
    }

    fn close_tagged_doors(&mut self, tag: i16, line_idx: usize, blaze: bool) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            self.close_door(sector, blaze);
        }
    }

    fn start_floor(
        &mut self,
        sector: usize,
        direction: i32,
        target: i32,
        speed: i32,
        cycling: bool,
        wait: u32,
    ) {
        if sector >= self.sectors.len() || self.sector_has_mover(sector) {
            return;
        }
        let current = self.sectors[sector].floor_height as i32;
        if !cycling {
            if direction > 0 && target <= current {
                return;
            }
            if direction < 0 && target >= current {
                return;
            }
        }
        let (high, low) = if direction > 0 {
            (target.max(current), current)
        } else {
            (current, target.min(current))
        };
        if cycling && high == low {
            return;
        }
        self.floor_moves.push(FloorMove {
            sector,
            state: FloorState::Moving,
            target: if direction > 0 { high } else { low },
            high,
            low,
            speed: speed.max(1),
            direction: if direction > 0 { 1 } else { -1 },
            wait,
            wait_left: 0,
            cycling,
        });
    }

    fn lower_floor_to_lowest(&mut self, tag: i16, line_idx: usize, speed: i32) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let target = self.lowest_floor_surrounding(sector);
            self.start_floor(sector, -1, target, speed, false, 0);
        }
    }

    fn lower_floor(&mut self, tag: i16, line_idx: usize) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let target = self.highest_floor_surrounding(sector);
            self.start_floor(sector, -1, target, 1, false, 0);
        }
    }

    fn turbo_lower_floor(&mut self, tag: i16, line_idx: usize) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let current = self.sectors[sector].floor_height as i32;
            let mut target = self.highest_floor_surrounding(sector);
            if target != current {
                target += 8;
            }
            self.start_floor(sector, -1, target, 4, false, 0);
        }
    }

    fn raise_floor_to_ceiling(&mut self, tag: i16, line_idx: usize, speed: i32) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let ceiling = self.sectors[sector].ceiling_height as i32;
            let target = (self.lowest_ceiling_surrounding(sector) - 8).min(ceiling - 8);
            self.start_floor(sector, 1, target, speed, false, 0);
        }
    }

    fn raise_floor_by(&mut self, tag: i16, line_idx: usize, amount: i32) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let current = self.sectors[sector].floor_height as i32;
            let ceiling = self.sectors[sector].ceiling_height as i32;
            let target = (current + amount).min(ceiling - 8);
            self.start_floor(sector, 1, target, 1, false, 0);
        }
    }

    fn raise_floor_to_nearest(&mut self, tag: i16, line_idx: usize) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let current = self.sectors[sector].floor_height as i32;
            if let Some(target) = self.next_highest_floor(sector, current) {
                self.start_floor(sector, 1, target, 1, false, 0);
            }
        }
    }

    fn plat_down_wait_up(&mut self, tag: i16, line_idx: usize, blaze: bool) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let current = self.sectors[sector].floor_height as i32;
            let low = self.lowest_floor_surrounding(sector).min(current);
            self.start_floor(sector, -1, low, 4, true, 105);
            if blaze {
                if let Some(movement) = self
                    .floor_moves
                    .iter_mut()
                    .find(|movement| movement.sector == sector)
                {
                    movement.speed = 8;
                }
            }
        }
    }

    fn plat_raise_to_nearest(&mut self, tag: i16, line_idx: usize) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let current = self.sectors[sector].floor_height as i32;
            if let Some(target) = self.next_highest_floor(sector, current) {
                self.start_floor(sector, 1, target, 1, false, 0);
            }
        }
    }

    fn build_stairs(&mut self, tag: i16, line_idx: usize, step: i32, speed: i32) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let current = self.sectors[sector].floor_height as i32;
            let ceiling = self.sectors[sector].ceiling_height as i32;
            let target = (current + step).min(ceiling - 8);
            self.start_floor(sector, 1, target, speed, false, 0);
        }
    }

    /// Donut rooms lower their inner tagged sector so the player can drop out.
    fn lower_donut(&mut self, tag: i16, line_idx: usize) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let low = self
                .lowest_floor_surrounding(sector)
                .min(self.sectors[sector].floor_height as i32);
            self.start_floor(sector, -1, low, 1, false, 0);
        }
    }

    fn stop_platforms(&mut self, tag: i16, line_idx: usize) {
        let sectors = self.sectors_for_tag_or_line(tag, line_idx);
        self.floor_moves
            .retain(|movement| !sectors.contains(&movement.sector));
    }

    fn turn_tag_lights_off(&mut self, tag: i16, line_idx: usize) {
        for sector in self.sectors_for_tag_or_line(tag, line_idx) {
            let min_light = self
                .surrounding_sectors(sector)
                .into_iter()
                .filter_map(|idx| self.sectors.get(idx))
                .map(|sec| sec.light_level)
                .min()
                .unwrap_or(0);
            if let Some(sec) = self.sectors.get_mut(sector) {
                sec.light_level = min_light;
                sec.base_light = min_light;
            }
        }
    }

    fn teleport_target(&self, tag: i16, line_idx: usize) -> Option<(f64, f64, f64)> {
        let sectors = self.sectors_for_tag_or_line(tag, line_idx);
        for sector in sectors {
            for thing in &self.things {
                if thing.kind == 14
                    && self.sector_index_at(thing.x as f64, thing.y as f64) == Some(sector)
                {
                    return Some((thing.x as f64, thing.y as f64, thing.angle as f64));
                }
            }
        }
        None
    }

    fn apply_special(&mut self, line_idx: usize, special: u16, tag: i16) -> SpecialOutcome {
        match special {
            // Manual doors. Doom uses the back side's sector for these.
            1 | 26 | 27 | 28 => {
                if let Some(sector) = self.line_action_sector(line_idx) {
                    self.start_door(sector, false, false);
                }
                SpecialOutcome::Activated
            }
            31..=34 => {
                if let Some(sector) = self.line_action_sector(line_idx) {
                    self.start_door(sector, true, false);
                }
                SpecialOutcome::Activated
            }
            117 => {
                if let Some(sector) = self.line_action_sector(line_idx) {
                    self.start_door(sector, false, true);
                }
                SpecialOutcome::Activated
            }
            118 => {
                if let Some(sector) = self.line_action_sector(line_idx) {
                    self.start_door(sector, true, true);
                }
                SpecialOutcome::Activated
            }
            // Keyed blazing doors that target their sector by tag.
            99 | 133..=137 => {
                self.tagged_doors(tag, line_idx, true, true);
                SpecialOutcome::Activated
            }

            // Tagged doors.
            2 | 86 | 103 | 46 => {
                self.tagged_doors(tag, line_idx, true, false);
                SpecialOutcome::Activated
            }
            61 => {
                self.tagged_doors(tag, line_idx, true, false);
                SpecialOutcome::Activated
            }
            4 | 29 | 63 | 90 => {
                self.tagged_doors(tag, line_idx, false, false);
                SpecialOutcome::Activated
            }
            76 => {
                // Close-then-open doors are rare; opening them is friendlier
                // than leaving the player trapped.
                self.tagged_doors(tag, line_idx, true, false);
                SpecialOutcome::Activated
            }
            105 | 108 | 111 | 114 => {
                self.tagged_doors(tag, line_idx, false, true);
                SpecialOutcome::Activated
            }
            106 | 109 | 112 | 115 => {
                self.tagged_doors(tag, line_idx, true, true);
                SpecialOutcome::Activated
            }
            3 | 42 | 50 | 75 | 107 | 110 | 113 | 116 => {
                self.close_tagged_doors(tag, line_idx, matches!(special, 107 | 110 | 113 | 116));
                SpecialOutcome::Activated
            }

            // Floors.
            7 | 8 => {
                self.build_stairs(tag, line_idx, 8, 1);
                SpecialOutcome::Activated
            }
            100 | 127 => {
                self.build_stairs(tag, line_idx, 16, 4);
                SpecialOutcome::Activated
            }
            9 => {
                self.lower_donut(tag, line_idx);
                SpecialOutcome::Activated
            }
            5 | 91 => {
                self.raise_floor_to_ceiling(tag, line_idx, 1);
                SpecialOutcome::Activated
            }
            130..=132 => {
                self.raise_floor_to_ceiling(tag, line_idx, 4);
                SpecialOutcome::Activated
            }
            18 | 69 | 128 => {
                self.raise_floor_to_nearest(tag, line_idx);
                SpecialOutcome::Activated
            }
            14 => {
                self.raise_floor_by(tag, line_idx, 32);
                SpecialOutcome::Activated
            }
            15 | 58 | 59 | 66 | 92 | 93 => {
                self.raise_floor_by(tag, line_idx, 24);
                SpecialOutcome::Activated
            }
            55 | 56 | 94 => {
                self.raise_floor_to_ceiling(tag, line_idx, 1);
                SpecialOutcome::Activated
            }
            64 | 65 => {
                self.raise_floor_to_ceiling(tag, line_idx, 1);
                SpecialOutcome::Activated
            }
            140 => {
                self.raise_floor_by(tag, line_idx, 512);
                SpecialOutcome::Activated
            }
            19 | 45 | 83 | 102 => {
                self.lower_floor(tag, line_idx);
                SpecialOutcome::Activated
            }
            23 | 38 | 60 | 82 => {
                self.lower_floor_to_lowest(tag, line_idx, 1);
                SpecialOutcome::Activated
            }
            36 | 70 | 71 | 98 => {
                self.turbo_lower_floor(tag, line_idx);
                SpecialOutcome::Activated
            }
            30 | 40 => {
                self.raise_floor_to_ceiling(tag, line_idx, 1);
                SpecialOutcome::Activated
            }
            37 | 84 => {
                self.lower_floor_to_lowest(tag, line_idx, 1);
                SpecialOutcome::Activated
            }

            // Platforms / lifts.
            10 | 21 | 62 | 88 => {
                self.plat_down_wait_up(tag, line_idx, false);
                SpecialOutcome::Activated
            }
            53 | 87 => {
                self.plat_down_wait_up(tag, line_idx, false);
                SpecialOutcome::Activated
            }
            121..=123 => {
                self.plat_down_wait_up(tag, line_idx, true);
                SpecialOutcome::Activated
            }
            20 | 22 | 47 | 68 | 95 => {
                self.plat_raise_to_nearest(tag, line_idx);
                SpecialOutcome::Activated
            }
            54 | 89 => {
                self.stop_platforms(tag, line_idx);
                SpecialOutcome::Activated
            }

            // Teleports.
            39 | 97 => match self.teleport_target(tag, line_idx) {
                Some((x, y, angle)) => SpecialOutcome::Teleport { x, y, angle },
                None => SpecialOutcome::Ignored,
            },

            // Exits.
            11 => SpecialOutcome::Exit { secret: false },
            51 => SpecialOutcome::Exit { secret: true },
            52 => SpecialOutcome::Exit { secret: false },
            124 => SpecialOutcome::Exit { secret: true },

            // Lighting.
            104 => {
                self.turn_tag_lights_off(tag, line_idx);
                SpecialOutcome::Activated
            }

            _ => SpecialOutcome::Ignored,
        }
    }

    fn change_switch_texture(&mut self, line_idx: usize) {
        let sides = {
            let Some(line) = self.linedefs.get(line_idx) else {
                return;
            };
            [line.front_sidedef, line.back_sidedef]
        };
        for side_idx in sides.into_iter().flatten() {
            let Some(side) = self.sidedefs.get_mut(side_idx) else {
                continue;
            };
            for texture in [
                &mut side.mid_texture,
                &mut side.top_texture,
                &mut side.bottom_texture,
            ] {
                if let Some(rest) = texture.strip_prefix("SW1") {
                    *texture = format!("SW2{rest}");
                    return;
                }
            }
        }
    }

    /// Casts a short use ray and activates the first usable special line.
    pub fn use_line(&mut self, x: f64, y: f64, angle: f64, keys: Keys) -> UseResult {
        let radians = angle.to_radians();
        let reach = 64.0;
        let end = (x + radians.cos() * reach, y + radians.sin() * reach);
        let mut hits = Vec::new();
        for (idx, line) in self.linedefs.iter().enumerate() {
            let (Some(a), Some(b)) = (self.vertices.get(line.v1), self.vertices.get(line.v2))
            else {
                continue;
            };
            let a = (a.x as f64, a.y as f64);
            let b = (b.x as f64, b.y as f64);
            if let Some(t) = Self::ray_segment_hit((x, y), end, a, b) {
                hits.push((t, idx));
            }
        }
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut line_idx = None;
        for (_, idx) in hits {
            let line = &self.linedefs[idx];
            if line.special != 0 && is_use_special(line.special) {
                line_idx = Some(idx);
                break;
            }
            // Solid walls stop the use trace; open portals let it continue.
            if line.back_sidedef.is_none() {
                return UseResult::Nothing;
            }
        }
        let Some(line_idx) = line_idx else {
            return UseResult::Nothing;
        };
        let (special, tag) = {
            let line = &self.linedefs[line_idx];
            (line.special, line.tag)
        };
        if let Some(color) = required_key(special) {
            if !keys.has(color) {
                return UseResult::Locked { color };
            }
        }
        let outcome = self.apply_special(line_idx, special, tag);
        match outcome {
            SpecialOutcome::Exit { secret } => UseResult::Exit { secret },
            SpecialOutcome::Teleport { .. } => UseResult::Nothing,
            SpecialOutcome::Activated => {
                if is_switch_special(special) {
                    self.change_switch_texture(line_idx);
                }
                if !is_manual_door_special(special) && !is_repeatable_special(special) {
                    if let Some(line) = self.linedefs.get_mut(line_idx) {
                        line.special = 0;
                    }
                }
                UseResult::Used
            }
            SpecialOutcome::Ignored => UseResult::Nothing,
        }
    }

    fn ray_segment_hit(
        start: (f64, f64),
        end: (f64, f64),
        a: (f64, f64),
        b: (f64, f64),
    ) -> Option<f64> {
        let (px, py) = start;
        let (ex, ey) = end;
        let (ax, ay) = a;
        let (bx, by) = b;
        let rx = ex - px;
        let ry = ey - py;
        let sx = bx - ax;
        let sy = by - ay;
        let denom = rx * sy - ry * sx;
        if denom.abs() < 1e-9 {
            return None;
        }
        let qx = ax - px;
        let qy = ay - py;
        let t = (qx * sy - qy * sx) / denom;
        let u = (qx * ry - qy * rx) / denom;
        if t > 0.0 && t <= 1.0 && (0.0..=1.0).contains(&u) {
            Some(t)
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn segment_crosses(
        px: f64,
        py: f64,
        nx: f64,
        ny: f64,
        ax: f64,
        ay: f64,
        bx: f64,
        by: f64,
    ) -> bool {
        let rx = nx - px;
        let ry = ny - py;
        let sx = bx - ax;
        let sy = by - ay;
        let denom = rx * sy - ry * sx;
        if denom.abs() < 1e-9 {
            return false;
        }
        let qx = ax - px;
        let qy = ay - py;
        let t = (qx * sy - qy * sx) / denom;
        let u = (qx * ry - qy * rx) / denom;
        t > 0.0 && t <= 1.0 && (0.0..=1.0).contains(&u)
    }

    fn cross_specials(
        &mut self,
        prev_x: f64,
        prev_y: f64,
        x: f64,
        y: f64,
    ) -> Option<(f64, f64, f64)> {
        let mut hits = Vec::new();
        for (idx, line) in self.linedefs.iter().enumerate() {
            if line.special == 0 || !is_cross_special(line.special) {
                continue;
            }
            let (Some(a), Some(b)) = (self.vertices.get(line.v1), self.vertices.get(line.v2))
            else {
                continue;
            };
            if Self::segment_crosses(
                prev_x, prev_y, x, y, a.x as f64, a.y as f64, b.x as f64, b.y as f64,
            ) {
                hits.push((idx, line.special, line.tag));
            }
        }
        let mut teleport = None;
        for (line_idx, special, tag) in hits {
            if !is_repeatable_special(special) {
                if let Some(line) = self.linedefs.get_mut(line_idx) {
                    line.special = 0;
                }
            }
            match self.apply_special(line_idx, special, tag) {
                SpecialOutcome::Exit { secret } => self.exit_request = Some(secret),
                SpecialOutcome::Teleport {
                    x: tx,
                    y: ty,
                    angle,
                } => teleport = Some((tx, ty, angle)),
                _ => {}
            }
        }
        teleport
    }

    fn tick_doors(&mut self, x: f64, y: f64) {
        let player_sector = self.sector_index_at(x, y);
        let mut remove = Vec::new();
        for idx in 0..self.doors.len() {
            let door = &mut self.doors[idx];
            let Some(sector) = self.sectors.get_mut(door.sector) else {
                remove.push(idx);
                continue;
            };
            match door.state {
                DoorState::Opening => {
                    let current = sector.ceiling_height as i32;
                    if current < door.target {
                        sector.ceiling_height = (current + door.speed).min(door.target) as i16;
                    } else if door.stay_open {
                        remove.push(idx);
                    } else {
                        door.state = DoorState::Waiting;
                        door.wait_left = 150;
                    }
                }
                DoorState::Waiting => {
                    if door.wait_left > 0 {
                        door.wait_left -= 1;
                    } else {
                        door.state = DoorState::Closing;
                    }
                }
                DoorState::Closing => {
                    // Never crush the player: reopen as soon as they step in.
                    if player_sector == Some(door.sector) {
                        door.state = DoorState::Opening;
                        continue;
                    }
                    let floor = sector.floor_height as i32;
                    let current = sector.ceiling_height as i32;
                    if current > floor {
                        sector.ceiling_height = (current - door.speed).max(floor) as i16;
                    } else {
                        remove.push(idx);
                    }
                }
            }
        }
        for idx in remove.into_iter().rev() {
            self.doors.remove(idx);
        }
    }

    fn tick_floor_moves(&mut self) {
        let mut remove = Vec::new();
        for idx in 0..self.floor_moves.len() {
            let movement = &mut self.floor_moves[idx];
            let Some(sector) = self.sectors.get_mut(movement.sector) else {
                remove.push(idx);
                continue;
            };
            match movement.state {
                FloorState::Waiting => {
                    if movement.wait_left > 0 {
                        movement.wait_left -= 1;
                    } else {
                        movement.state = FloorState::Moving;
                        movement.direction = 1;
                        movement.target = movement.high;
                    }
                }
                FloorState::Moving => {
                    let current = sector.floor_height as i32;
                    if movement.direction > 0 {
                        if current < movement.target {
                            sector.floor_height =
                                (current + movement.speed).min(movement.target) as i16;
                        } else {
                            remove.push(idx);
                        }
                    } else if current > movement.target {
                        sector.floor_height =
                            (current - movement.speed).max(movement.target) as i16;
                    } else if movement.cycling {
                        movement.state = FloorState::Waiting;
                        movement.wait_left = movement.wait;
                    } else {
                        remove.push(idx);
                    }
                }
            }
        }
        for idx in remove.into_iter().rev() {
            self.floor_moves.remove(idx);
        }
    }

    fn tick_lights(&mut self) {
        for (idx, sector) in self.sectors.iter_mut().enumerate() {
            let phase = (self
                .ticks
                .wrapping_mul(1103515245)
                .wrapping_add(idx as u32 * 12345)
                >> 15)
                & 1;
            match sector.special {
                1 | 12 => {
                    sector.light_level = if phase == 0 {
                        sector.base_light
                    } else {
                        (sector.base_light - 32).max(0)
                    };
                }
                2 | 13 => {
                    let strobe = ((self.ticks / 4) + idx as u32).is_multiple_of(2);
                    sector.light_level = if strobe {
                        sector.base_light
                    } else {
                        (sector.base_light - 32).max(0)
                    };
                }
                3 => {
                    let strobe = ((self.ticks / 12) + idx as u32).is_multiple_of(2);
                    sector.light_level = if strobe {
                        sector.base_light
                    } else {
                        (sector.base_light - 24).max(0)
                    };
                }
                17 => {
                    sector.light_level = if phase == 0 {
                        sector.base_light
                    } else {
                        (sector.base_light - 16).max(0)
                    };
                }
                _ => {}
            }
        }
    }

    fn check_sector_specials(&mut self, x: f64, y: f64) {
        let Some(idx) = self.sector_index_at(x, y) else {
            return;
        };
        let Some(sector) = self.sectors.get_mut(idx) else {
            return;
        };
        if sector.special == 9 {
            sector.special = 0;
            self.secrets_found = self.secrets_found.saturating_add(1);
        }
    }

    /// Advances all sector/line specials by one game tic. Returns a teleport
    /// destination when the player crossed a teleport line.
    pub fn tick_specials(
        &mut self,
        x: f64,
        y: f64,
        prev_x: f64,
        prev_y: f64,
    ) -> Option<(f64, f64, f64)> {
        self.ticks = self.ticks.wrapping_add(1);
        self.tick_doors(x, y);
        self.tick_floor_moves();
        self.tick_lights();
        self.check_sector_specials(x, y);
        self.cross_specials(prev_x, prev_y, x, y)
    }

    /// E1M8: when every Baron of Hell is dead, lower the tag 666 sectors.
    pub fn trigger_boss_special(&mut self) {
        if self.boss_triggered {
            return;
        }
        self.boss_triggered = true;
        for sector in self.tagged_sectors(666) {
            let target = self.lowest_floor_surrounding(sector);
            self.start_floor(sector, -1, target, 1, false, 0);
        }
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
                base_light: light_level,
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

        let secrets_total = sectors.iter().filter(|sector| sector.special == 9).count() as u32;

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
            ticks: 0,
            secrets_found: 0,
            secrets_total,
            exit_request: None,
            doors: Vec::new(),
            floor_moves: Vec::new(),
            boss_triggered: false,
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

    fn load_map(name: &str) -> Map {
        let path = if std::path::Path::new("DOOM1.WAD").exists() {
            "DOOM1.WAD"
        } else {
            "../DOOM1.WAD"
        };
        let wad = Wad::open(path).expect("open test WAD");
        Map::load(&wad, name).expect("load map")
    }

    fn front_approach(map: &Map, line_idx: usize, distance: f64) -> (f64, f64, f64) {
        let line = &map.linedefs[line_idx];
        let a = map.vertices[line.v1];
        let b = map.vertices[line.v2];
        let mid = (
            (a.x as f64 + b.x as f64) / 2.0,
            (a.y as f64 + b.y as f64) / 2.0,
        );
        let dx = b.x as f64 - a.x as f64;
        let dy = b.y as f64 - a.y as f64;
        let length = dx.hypot(dy).max(1.0);
        // Right-hand normal points into the linedef's front sector.
        let normal = (dy / length, -dx / length);
        let x = mid.0 + normal.0 * distance;
        let y = mid.1 + normal.1 * distance;
        let angle = (mid.1 - y).atan2(mid.0 - x).to_degrees();
        (x, y, angle)
    }

    #[test]
    fn use_key_opens_a_manual_door() {
        let mut map = e1m1();
        let line_idx = map
            .linedefs
            .iter()
            .position(|line| line.special == 1)
            .expect("E1M1 has a manual door");
        let door_sector = map.line_sectors(&map.linedefs[line_idx]).1.unwrap();
        let before = map.sectors[door_sector].ceiling_height;
        let (x, y, angle) = front_approach(&map, line_idx, 24.0);

        assert_eq!(map.use_line(x, y, angle, Keys::default()), UseResult::Used);
        for _ in 0..40 {
            map.tick_specials(x, y, x, y);
        }
        assert!(
            map.sectors[door_sector].ceiling_height > before,
            "the door ceiling should rise after using it"
        );
    }

    #[test]
    fn locked_doors_need_the_matching_key() {
        let mut map = load_map("E1M2");
        let line_idx = map
            .linedefs
            .iter()
            .position(|line| line.special == 28)
            .expect("E1M2 has a red-locked door");
        let door_sector = map.line_sectors(&map.linedefs[line_idx]).1.unwrap();
        let before = map.sectors[door_sector].ceiling_height;
        let (x, y, angle) = front_approach(&map, line_idx, 20.0);

        assert_eq!(
            map.use_line(x, y, angle, Keys::default()),
            UseResult::Locked {
                color: KeyColor::Red
            }
        );
        for _ in 0..40 {
            map.tick_specials(x, y, x, y);
        }
        assert_eq!(
            map.sectors[door_sector].ceiling_height, before,
            "a locked door must not move without the key"
        );

        let red_key = Keys {
            red: true,
            ..Keys::default()
        };
        assert_eq!(
            map.use_line(x, y, angle, red_key),
            UseResult::Used,
            "the red key should open the door"
        );
        for _ in 0..40 {
            map.tick_specials(x, y, x, y);
        }
        assert!(
            map.sectors[door_sector].ceiling_height > before,
            "the door should rise once the key is held"
        );
    }

    #[test]
    fn walking_over_a_lift_line_starts_the_platform() {
        let mut map = e1m1();
        let line_idx = map
            .linedefs
            .iter()
            .position(|line| line.special == 88)
            .expect("E1M1 has a lift line");
        let (_, _, mid) = crosses(&map, &map.linedefs[line_idx]);
        let line = &map.linedefs[line_idx];
        let a = map.vertices[line.v1];
        let b = map.vertices[line.v2];
        let dx = b.x as f64 - a.x as f64;
        let dy = b.y as f64 - a.y as f64;
        let length = dx.hypot(dy).max(1.0);
        let normal = (dy / length, -dx / length);
        let from = (mid.0 - normal.0 * 8.0, mid.1 - normal.1 * 8.0);
        let to = (mid.0 + normal.0 * 8.0, mid.1 + normal.1 * 8.0);

        assert!(map.tick_specials(to.0, to.1, from.0, from.1).is_none());
        assert!(
            !map.floor_moves.is_empty(),
            "crossing the lift line should start a floor mover"
        );
    }

    #[test]
    fn teleport_lines_move_the_player_to_a_landing_thing() {
        let mut map = load_map("E1M5");
        let line_idx = map
            .linedefs
            .iter()
            .position(|line| line.special == 97)
            .expect("E1M5 has teleport lines");
        let (_, _, mid) = crosses(&map, &map.linedefs[line_idx]);
        let line = &map.linedefs[line_idx];
        let a = map.vertices[line.v1];
        let b = map.vertices[line.v2];
        let dx = b.x as f64 - a.x as f64;
        let dy = b.y as f64 - a.y as f64;
        let length = dx.hypot(dy).max(1.0);
        let normal = (dy / length, -dx / length);
        let from = (mid.0 - normal.0 * 8.0, mid.1 - normal.1 * 8.0);
        let to = (mid.0 + normal.0 * 8.0, mid.1 + normal.1 * 8.0);

        let teleport = map
            .tick_specials(to.0, to.1, from.0, from.1)
            .expect("crossing the teleport line should teleport");
        assert!(
            map.things.iter().any(|thing| thing.kind == 14
                && (thing.x as f64 - teleport.0).abs() < 0.01
                && (thing.y as f64 - teleport.1).abs() < 0.01),
            "teleport should land on a type-14 teleport destination"
        );
    }

    #[test]
    fn boss_death_opens_the_e1m8_tag_666_passage() {
        let mut map = load_map("E1M8");
        let tagged = map.tagged_sectors(666);
        assert!(!tagged.is_empty(), "E1M8 should have tag 666 sectors");
        let before = map.sectors[tagged[0]].floor_height;
        map.trigger_boss_special();
        for _ in 0..1000 {
            map.tick_specials(0.0, 0.0, 0.0, 0.0);
        }
        assert!(
            map.sectors[tagged[0]].floor_height < before,
            "tag 666 floor should lower after the bosses die"
        );
    }

    #[test]
    fn use_on_an_exit_switch_reports_the_level_exit() {
        let mut map = e1m1();
        let line_idx = map
            .linedefs
            .iter()
            .position(|line| line.special == 11)
            .expect("E1M1 has an exit switch");
        let (x, y, angle) = front_approach(&map, line_idx, 12.0);
        assert_eq!(
            map.use_line(x, y, angle, Keys::default()),
            UseResult::Exit { secret: false }
        );
    }

    #[test]
    fn tagged_lift_lines_start_the_matching_platform() {
        let mut map = load_map("E1M8");
        let line_idx = map
            .linedefs
            .iter()
            .position(|line| line.special == 62 && line.tag != 0)
            .expect("E1M8 has a tagged lift line");
        let tag = map.linedefs[line_idx].tag;
        let tagged = map.tagged_sectors(tag);
        assert!(!tagged.is_empty(), "the lift tag should resolve to sectors");
        let (from, to, _) = crosses(&map, &map.linedefs[line_idx]);

        map.tick_specials(to.0, to.1, from.0, from.1);

        assert!(
            map.floor_moves
                .iter()
                .any(|movement| tagged.contains(&movement.sector)),
            "crossing the lift line should move the tagged sector"
        );
    }

    #[test]
    fn switch_stairs_raise_the_tagged_floor() {
        let mut map = load_map("E1M8");
        let line_idx = map
            .linedefs
            .iter()
            .position(|line| line.special == 7)
            .expect("E1M8 has switch stairs");
        let tag = map.linedefs[line_idx].tag;
        let sectors = map.tagged_sectors(tag);
        assert!(
            !sectors.is_empty(),
            "the stairs tag should resolve to sectors"
        );
        let before = map.sectors[sectors[0]].floor_height;
        let (x, y, angle) = front_approach(&map, line_idx, 12.0);

        assert_eq!(map.use_line(x, y, angle, Keys::default()), UseResult::Used);
        for _ in 0..40 {
            map.tick_specials(x, y, x, y);
        }

        assert!(
            map.sectors[sectors[0]].floor_height > before,
            "the tagged stairs sector should rise"
        );
    }
}
