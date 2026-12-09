//! Authentic DOOM 2.5D Software Renderer.
//! Faithfully implements John Carmack's BSP front-to-back traversal,
//! 1D solid segment occlusion clipping (`solidsegs`),
//! textured wall columns with pegging and colormaps,
//! and floor/ceiling visplane horizontal flat raycasting.

use crate::game::{Enemy, Game};
use crate::map::{LineDef, Map, Sector, Seg, SideDef};
use crate::math::{
    point_on_side, point_to_angle, Angle, ANG180, ANG45, ANG90, FINEANGLES, FRACUNIT, PROJECTION,
    SCREENHEIGHT, SCREENWIDTH,
};
use crate::palette::{Colormap, Palette};
use crate::patch::Picture;
use crate::textures::TextureManager;
use crate::wad::Wad;

pub const SCREEN_WIDTH: usize = SCREENWIDTH;
pub const SCREEN_HEIGHT: usize = SCREENHEIGHT;
pub const CENTER_X: i32 = (SCREEN_WIDTH / 2) as i32;
pub const CENTER_Y: i32 = (SCREEN_HEIGHT / 2) as i32;

// LineDef flags
pub const ML_DONTPEGTOP: u16 = 8;
pub const ML_DONTPEGBOTTOM: u16 = 16;

#[derive(Clone, Debug)]
pub struct Camera {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub angle: f64, // degrees
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipRange {
    pub first: i32,
    pub last: i32,
}

#[derive(Clone, Debug)]
pub struct Visplane {
    pub height: i16,
    pub pic_name: String,
    pub light_level: i16,
    pub min_x: usize,
    pub max_x: usize,
    /// Independent visible spans per column. A column may have gaps where a
    /// nearer wall covers the same plane; collapsing these into one range
    /// paints the plane over the wall and creates the flashing blue blocks.
    pub spans: Vec<Vec<(u8, u8)>>,
}

impl Visplane {
    pub fn new(height: i16, pic_name: String, light_level: i16) -> Self {
        Self {
            height,
            pic_name,
            light_level,
            min_x: SCREEN_WIDTH,
            max_x: 0,
            spans: vec![Vec::new(); SCREEN_WIDTH],
        }
    }
}

pub struct Renderer {
    pub width: usize,
    pub height: usize,
    pub framebuffer: Vec<u32>,
    pub depth_buffer: Vec<f64>,

    // 1D Occlusion tracking
    pub solid_segs: Vec<ClipRange>,
    pub ceiling_clip: [i32; SCREEN_WIDTH],
    pub floor_clip: [i32; SCREEN_WIDTH],

    // Visplanes
    pub visplanes: Vec<Visplane>,

    pub show_automap: bool,
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            width: SCREEN_WIDTH,
            height: SCREEN_HEIGHT,
            framebuffer: vec![0xFF000000; SCREEN_WIDTH * SCREEN_HEIGHT],
            depth_buffer: vec![f64::INFINITY; SCREEN_WIDTH * SCREEN_HEIGHT],
            solid_segs: Vec::with_capacity(64),
            ceiling_clip: [-1; SCREEN_WIDTH],
            floor_clip: [SCREEN_HEIGHT as i32; SCREEN_WIDTH],
            visplanes: Vec::with_capacity(128),
            show_automap: false,
        }
    }

    pub fn clear_frame(&mut self) {
        // Reset framebuffer to dark clear
        for p in self.framebuffer.iter_mut() {
            *p = 0xFF000000;
        }
        self.depth_buffer.fill(f64::INFINITY);

        // Reset solid segment sentinels
        self.solid_segs.clear();
        self.solid_segs.push(ClipRange {
            first: i32::MIN,
            last: -1,
        });
        self.solid_segs.push(ClipRange {
            first: SCREEN_WIDTH as i32,
            last: i32::MAX,
        });

        // Reset column vertical bounds
        for x in 0..SCREEN_WIDTH {
            self.ceiling_clip[x] = -1;
            self.floor_clip[x] = SCREEN_HEIGHT as i32;
        }

        self.visplanes.clear();
    }

    pub fn render_frame(
        &mut self,
        map: &Map,
        camera: &Camera,
        palette: &Palette,
        colormap: &Colormap,
        tex_mgr: &TextureManager,
    ) {
        if self.show_automap {
            self.render_automap(map, camera);
            return;
        }

        self.clear_frame();

        // 1. Traverse BSP front-to-back to draw wall columns and accumulate visplanes
        if !map.nodes.is_empty() {
            let root_node = map.nodes.len() - 1;
            self.render_bsp_node(map, camera, palette, colormap, tex_mgr, root_node);
        }

        // 2. Render all floor, ceiling, and sky visplanes
        self.draw_visplanes(camera, palette, colormap, tex_mgr);
    }

    /// Draw the original status bar and starting pistol from the loaded IWAD.
    pub fn draw_classic_hud(&mut self, wad: &Wad, palette: &Palette) {
        if let Some(data) = wad.get_lump("STBAR") {
            if let Ok(pic) = Picture::from_bytes(data) {
                self.blit_patch(&pic, 0, SCREEN_HEIGHT as i32 - pic.height as i32, palette);
            }
        }
        if let Some(data) = wad.get_lump("PISGA0") {
            if let Ok(pic) = Picture::from_bytes(data) {
                // First-person weapon patches use offsets relative to the
                // world sprite origin, not the screen center. Anchor the
                // pistol directly above the status bar instead.
                let x = (SCREEN_WIDTH as i32 - pic.width as i32) / 2;
                let y = SCREEN_HEIGHT as i32 - 32 - pic.height as i32;
                self.blit_patch(&pic, x, y, palette);
            }
        }
    }

    pub fn draw_muzzle_flash(&mut self, wad: &Wad, palette: &Palette) {
        if let Some(data) = wad.get_lump("PISFA0") {
            if let Ok(pic) = Picture::from_bytes(data) {
                let x = (SCREEN_WIDTH as i32 - pic.width as i32) / 2;
                let y = SCREEN_HEIGHT as i32 - 32 - 62 - pic.height as i32 / 2;
                self.blit_patch(&pic, x, y, palette);
            }
        }
    }

    pub fn draw_enemies(
        &mut self,
        camera: &Camera,
        game: &Game,
        palette: &Palette,
        colormap: &Colormap,
    ) {
        let focal = CENTER_X as f64 / (std::f64::consts::FRAC_PI_4).tan();
        let mut order: Vec<usize> = game
            .enemies
            .iter()
            .enumerate()
            .filter(|(_, e)| e.alive && game.sprites.contains_key(&e.kind))
            .map(|(i, _)| i)
            .collect();
        order.sort_by(|&a, &b| {
            let distance = |e: &Enemy| (e.x - camera.x).hypot(e.y - camera.y);
            distance(&game.enemies[b]).total_cmp(&distance(&game.enemies[a]))
        });
        for index in order {
            let enemy = &game.enemies[index];
            let dx = enemy.x - camera.x;
            let dy = enemy.y - camera.y;
            let distance = dx.hypot(dy);
            let delta =
                (dy.atan2(dx).to_degrees() - camera.angle + 180.0).rem_euclid(360.0) - 180.0;
            if distance < 24.0 || delta.abs() > 48.0 {
                continue;
            }
            let depth = distance * delta.to_radians().cos();
            if depth <= 0.0 {
                continue;
            }
            let center_x = (CENTER_X as f64 - delta.to_radians().tan() * focal).round() as i32;
            let scale = focal / depth;
            let pic = &game.sprites[&enemy.kind];
            let draw_width = (pic.width as f64 * scale).round().max(1.0) as i32;
            let draw_height = (pic.height as f64 * scale).round().max(1.0) as i32;
            if draw_width > SCREEN_WIDTH as i32 * 2 || draw_height > SCREEN_HEIGHT as i32 * 2 {
                continue;
            }
            let left = center_x - draw_width / 2;
            let bottom = CENTER_Y + (camera.z * scale).round() as i32;
            let top = bottom - draw_height;
            let shade = ((31.0 - 18.0 + distance / 100.0).clamp(0.0, 31.0)) as usize;
            for sy in top.max(0)..(top + draw_height).min(SCREEN_HEIGHT as i32) {
                let py =
                    ((sy - top) as usize * pic.height / draw_height as usize).min(pic.height - 1);
                for sx in left.max(0)..(left + draw_width).min(SCREEN_WIDTH as i32) {
                    let px =
                        ((sx - left) as usize * pic.width / draw_width as usize).min(pic.width - 1);
                    if let Some(color) = pic.pixels[py * pic.width + px] {
                        let pixel = sy as usize * SCREEN_WIDTH + sx as usize;
                        if depth >= self.depth_buffer[pixel] {
                            continue;
                        }
                        let shaded = colormap.shade(shade, color);
                        self.framebuffer[pixel] = palette.get_color(0, shaded);
                    }
                }
            }
        }
    }

    pub fn draw_pickups(
        &mut self,
        camera: &Camera,
        game: &Game,
        palette: &Palette,
        colormap: &Colormap,
    ) {
        let focal = CENTER_X as f64 / (std::f64::consts::FRAC_PI_4).tan();
        let mut order: Vec<usize> = game
            .pickups
            .iter()
            .enumerate()
            .filter(|(_, p)| p.available && game.sprites.contains_key(&p.kind))
            .map(|(i, _)| i)
            .collect();
        order.sort_by(|&a, &b| {
            let distance = |p: &crate::game::Pickup| (p.x - camera.x).hypot(p.y - camera.y);
            distance(&game.pickups[b]).total_cmp(&distance(&game.pickups[a]))
        });
        for index in order {
            let pickup = &game.pickups[index];
            let dx = pickup.x - camera.x;
            let dy = pickup.y - camera.y;
            let distance = dx.hypot(dy);
            let delta =
                (dy.atan2(dx).to_degrees() - camera.angle + 180.0).rem_euclid(360.0) - 180.0;
            if distance < 8.0 || delta.abs() > 48.0 {
                continue;
            }
            let depth = distance * delta.to_radians().cos();
            if depth <= 0.0 {
                continue;
            }
            let center_x = (CENTER_X as f64 - delta.to_radians().tan() * focal).round() as i32;
            let scale = focal / depth;
            let pic = &game.sprites[&pickup.kind];
            let draw_width = (pic.width as f64 * scale).round().max(1.0) as i32;
            let draw_height = (pic.height as f64 * scale).round().max(1.0) as i32;
            if draw_width > SCREEN_WIDTH as i32 * 2 || draw_height > SCREEN_HEIGHT as i32 * 2 {
                continue;
            }
            let left = center_x - draw_width / 2;
            let bottom = CENTER_Y + (camera.z * scale).round() as i32;
            let top = bottom - draw_height;
            let shade = ((31.0 - 18.0 + distance / 100.0).clamp(0.0, 31.0)) as usize;
            for sy in top.max(0)..(top + draw_height).min(SCREEN_HEIGHT as i32) {
                let py =
                    ((sy - top) as usize * pic.height / draw_height as usize).min(pic.height - 1);
                for sx in left.max(0)..(left + draw_width).min(SCREEN_WIDTH as i32) {
                    let px =
                        ((sx - left) as usize * pic.width / draw_width as usize).min(pic.width - 1);
                    if let Some(color) = pic.pixels[py * pic.width + px] {
                        let pixel = sy as usize * SCREEN_WIDTH + sx as usize;
                        if depth >= self.depth_buffer[pixel] {
                            continue;
                        }
                        let shaded = colormap.shade(shade, color);
                        self.framebuffer[pixel] = palette.get_color(0, shaded);
                    }
                }
            }
        }
    }

    pub fn draw_game_overlay(
        &mut self,
        game: &Game,
        map: &Map,
        level: &str,
        at_exit: bool,
        palette: &Palette,
    ) {
        self.draw_number(10, 181, game.ammo.max(0) as usize, palette);
        self.draw_number(61, 181, game.health.max(0) as usize, palette);
        self.draw_number(116, 181, game.kills, palette);
        let progress = if map.secrets_total > 0 {
            format!(
                "{level} KILLS {}/{}  SECRETS {}/{}",
                game.kills, game.total, map.secrets_found, map.secrets_total
            )
        } else {
            format!("{level} KILLS {}/{}", game.kills, game.total)
        };
        self.draw_text(8, 5, &progress, 0xFFFFD050);
        let mut key_x = 190;
        if game.keys.blue {
            self.draw_text(key_x, 181, "B", 0xFF4A6AFF);
            key_x += 8;
        }
        if game.keys.yellow {
            self.draw_text(key_x, 181, "Y", 0xFFFFD040);
            key_x += 8;
        }
        if game.keys.red {
            self.draw_text(key_x, 181, "R", 0xFFFF5050);
        }
        if let Some(note) = game.notification {
            self.draw_text(8, 14, note, 0xFFFFD050);
        }
        if game.message_timer > 0 || game.health <= 0 || game.all_dead() || at_exit || game.won {
            let message = if game.won {
                "EPISODE CLEARED - WELL DONE MARINE"
            } else if game.health <= 0 {
                "YOU DIED - R TO RESTART"
            } else if at_exit {
                "EXIT FOUND - PRESS F TO ADVANCE"
            } else if game.all_dead() {
                "AREA CLEAR - FIND EXIT OR PRESS ENTER"
            } else if level == "E1M1" {
                "PHOBOS BASE LOST. FIGHT THROUGH THE HANGAR."
            } else {
                "CLEAR THE BASE. FIND THE EXIT."
            };
            self.draw_text(8, 23, message, 0xFFFFFFFF);
        }
    }

    fn draw_number(&mut self, x: i32, y: i32, value: usize, _palette: &Palette) {
        let text = format!("{}", value.min(999));
        self.draw_text(x, y, &text, 0xFFFFFFFF);
    }

    fn draw_text(&mut self, mut x: i32, y: i32, text: &str, color: u32) {
        for ch in text.chars() {
            let rows = glyph(ch.to_ascii_uppercase());
            for (gy, row) in rows.iter().enumerate() {
                for gx in 0..3 {
                    if row & (1 << (2 - gx)) != 0 {
                        let sx = x + gx;
                        let sy = y + gy as i32;
                        if sx >= 0
                            && sx < SCREEN_WIDTH as i32
                            && sy >= 0
                            && sy < SCREEN_HEIGHT as i32
                        {
                            self.framebuffer[sy as usize * SCREEN_WIDTH + sx as usize] = color;
                        }
                    }
                }
            }
            x += 4;
        }
    }

    fn blit_patch(&mut self, pic: &Picture, x: i32, y: i32, palette: &Palette) {
        for py in 0..pic.height {
            for px in 0..pic.width {
                let sx = x + px as i32;
                let sy = y + py as i32;
                if sx < 0 || sx >= SCREEN_WIDTH as i32 || sy < 0 || sy >= SCREEN_HEIGHT as i32 {
                    continue;
                }
                if let Some(index) = pic.pixels[py * pic.width + px] {
                    self.framebuffer[sy as usize * SCREEN_WIDTH + sx as usize] =
                        palette.get_color(0, index);
                }
            }
        }
    }

    fn is_all_occluded(&self) -> bool {
        self.solid_segs.len() == 1
    }

    /// Front-to-back BSP tree traversal
    fn render_bsp_node(
        &mut self,
        map: &Map,
        camera: &Camera,
        palette: &Palette,
        colormap: &Colormap,
        tex_mgr: &TextureManager,
        node_idx: usize,
    ) {
        if self.is_all_occluded() {
            return;
        }

        let node = &map.nodes[node_idx];

        // Determine which side of partition line camera is on
        let side = point_on_side(
            camera.x,
            camera.y,
            node.x as f64,
            node.y as f64,
            node.dx as f64,
            node.dy as f64,
        );

        // First visit the side the camera is on (front space)
        if node.is_subsector(side) {
            let ssec_idx = node.get_subsector_idx(side);
            self.render_subsector(map, camera, palette, colormap, tex_mgr, ssec_idx);
        } else {
            let next_node = node.get_node_idx(side);
            if next_node < map.nodes.len() {
                self.render_bsp_node(map, camera, palette, colormap, tex_mgr, next_node);
            }
        }

        if self.is_all_occluded() {
            return;
        }

        // Then visit the opposite side (back space)
        let other_side = side ^ 1;
        if node.is_subsector(other_side) {
            let ssec_idx = node.get_subsector_idx(other_side);
            self.render_subsector(map, camera, palette, colormap, tex_mgr, ssec_idx);
        } else {
            let next_node = node.get_node_idx(other_side);
            if next_node < map.nodes.len() {
                self.render_bsp_node(map, camera, palette, colormap, tex_mgr, next_node);
            }
        }
    }

    fn render_subsector(
        &mut self,
        map: &Map,
        camera: &Camera,
        palette: &Palette,
        colormap: &Colormap,
        tex_mgr: &TextureManager,
        ssec_idx: usize,
    ) {
        if ssec_idx >= map.subsectors.len() {
            return;
        }
        let ssec = &map.subsectors[ssec_idx];
        for i in 0..ssec.num_segs {
            let seg_idx = ssec.first_seg + i;
            if seg_idx < map.segs.len() {
                let seg = &map.segs[seg_idx];
                self.add_line(map, camera, palette, colormap, tex_mgr, seg);
            }
        }
    }

    /// Carmack's R_AddLine
    fn add_line(
        &mut self,
        map: &Map,
        camera: &Camera,
        palette: &Palette,
        colormap: &Colormap,
        tex_mgr: &TextureManager,
        seg: &Seg,
    ) {
        let v1 = &map.vertices[seg.v1];
        let v2 = &map.vertices[seg.v2];

        let mut angle1 = point_to_angle(v1.x as f64, v1.y as f64, camera.x, camera.y);
        let mut angle2 = point_to_angle(v2.x as f64, v2.y as f64, camera.x, camera.y);

        // Backface culling: seg faces away if span >= 180 degrees
        let span = angle1 - angle2;
        if span.0 >= ANG180 {
            return;
        }

        let view_angle = Angle::from_degrees(camera.angle);
        let rw_angle1 = angle1;
        angle1 = angle1 - view_angle;
        angle2 = angle2 - view_angle;

        let clipangle = PROJECTION.clipangle;

        // Clip to left edge of FOV
        let mut tspan = angle1 + clipangle;
        if tspan.0 > 2 * clipangle.0 {
            tspan.0 -= 2 * clipangle.0;
            if tspan.0 >= span.0 {
                return; // Entirely to the left of view
            }
            angle1 = clipangle;
        }

        // Clip to right edge of FOV
        let mut tspan2 = clipangle - angle2;
        if tspan2.0 > 2 * clipangle.0 {
            tspan2.0 -= 2 * clipangle.0;
            if tspan2.0 >= span.0 {
                return; // Entirely to the right of view
            }
            angle2 = -clipangle;
        }

        // Convert angles to screen X
        let fine1 = ((angle1.0.wrapping_add(ANG90) >> crate::math::ANGLETOFINESHIFT) as usize)
            & (FINEANGLES / 2 - 1);
        let fine2 = ((angle2.0.wrapping_add(ANG90) >> crate::math::ANGLETOFINESHIFT) as usize)
            & (FINEANGLES / 2 - 1);

        let x1 = PROJECTION.viewangletox[fine1];
        let x2 = PROJECTION.viewangletox[fine2];

        if x1 >= x2 {
            return;
        }

        let linedef = &map.linedefs[seg.linedef];
        let is_two_sided = linedef.back_sidedef.is_some();

        let front_side_idx = if seg.side == 0 {
            linedef.front_sidedef
        } else {
            linedef.back_sidedef
        };
        let back_side_idx = if seg.side == 0 {
            linedef.back_sidedef
        } else {
            linedef.front_sidedef
        };

        let front_side = match front_side_idx {
            Some(idx) if idx < map.sidedefs.len() => &map.sidedefs[idx],
            _ => return,
        };
        let front_sector = &map.sectors[front_side.sector];

        let back_sector = back_side_idx.and_then(|idx| {
            if idx < map.sidedefs.len() {
                Some(&map.sectors[map.sidedefs[idx].sector])
            } else {
                None
            }
        });

        // Check if portal is closed door
        let is_closed_door = if let Some(back_sec) = back_sector {
            back_sec.ceiling_height <= front_sector.floor_height
                || back_sec.floor_height >= front_sector.ceiling_height
        } else {
            false
        };

        if !is_two_sided || is_closed_door {
            // Solid wall clipping
            let visible_ranges = self.clip_solid_wall_segment(x1, x2 - 1);
            for (start, stop) in visible_ranges {
                self.render_wall_range(
                    map,
                    camera,
                    palette,
                    colormap,
                    tex_mgr,
                    seg,
                    linedef,
                    front_side,
                    front_sector,
                    None,
                    rw_angle1,
                    start,
                    stop,
                );
            }
        } else {
            // Portal / window clipping
            let visible_ranges = self.clip_pass_wall_segment(x1, x2 - 1);
            for (start, stop) in visible_ranges {
                self.render_wall_range(
                    map,
                    camera,
                    palette,
                    colormap,
                    tex_mgr,
                    seg,
                    linedef,
                    front_side,
                    front_sector,
                    back_sector,
                    rw_angle1,
                    start,
                    stop,
                );
            }
        }
    }

    /// Carmack's R_ClipSolidWallSegment
    fn clip_solid_wall_segment(&mut self, first: i32, last: i32) -> Vec<(i32, i32)> {
        let mut visible = Vec::new();
        let mut i = 0;

        while i < self.solid_segs.len() && self.solid_segs[i].last < first - 1 {
            i += 1;
        }

        if i >= self.solid_segs.len() {
            return visible;
        }

        if first < self.solid_segs[i].first {
            if last < self.solid_segs[i].first - 1 {
                visible.push((first, last));
                self.solid_segs.insert(i, ClipRange { first, last });
                return visible;
            }
            visible.push((first, self.solid_segs[i].first - 1));
            self.solid_segs[i].first = first;
        }

        if last <= self.solid_segs[i].last {
            return visible;
        }

        let mut next = i;
        while next + 1 < self.solid_segs.len() && last >= self.solid_segs[next + 1].first - 1 {
            visible.push((
                self.solid_segs[next].last + 1,
                self.solid_segs[next + 1].first - 1,
            ));
            next += 1;

            if last <= self.solid_segs[next].last {
                self.solid_segs[i].last = self.solid_segs[next].last;
                self.solid_segs.drain((i + 1)..=next);
                return visible;
            }
        }

        visible.push((self.solid_segs[next].last + 1, last));
        self.solid_segs[i].last = last;
        if next > i {
            self.solid_segs.drain((i + 1)..=next);
        }

        visible
    }

    /// Carmack's R_ClipPassWallSegment
    fn clip_pass_wall_segment(&self, first: i32, last: i32) -> Vec<(i32, i32)> {
        let mut visible = Vec::new();
        let mut i = 0;

        while i < self.solid_segs.len() && self.solid_segs[i].last < first - 1 {
            i += 1;
        }

        if i >= self.solid_segs.len() {
            return visible;
        }

        if first < self.solid_segs[i].first {
            if last < self.solid_segs[i].first - 1 {
                visible.push((first, last));
                return visible;
            }
            visible.push((first, self.solid_segs[i].first - 1));
        }

        if last <= self.solid_segs[i].last {
            return visible;
        }

        let mut next = i;
        while next + 1 < self.solid_segs.len() && last >= self.solid_segs[next + 1].first - 1 {
            visible.push((
                self.solid_segs[next].last + 1,
                self.solid_segs[next + 1].first - 1,
            ));
            next += 1;

            if last <= self.solid_segs[next].last {
                return visible;
            }
        }

        visible.push((self.solid_segs[next].last + 1, last));
        visible
    }

    /// R_StoreWallRange & R_RenderSegLoop
    #[allow(clippy::too_many_arguments)]
    fn render_wall_range(
        &mut self,
        map: &Map,
        camera: &Camera,
        palette: &Palette,
        colormap: &Colormap,
        tex_mgr: &TextureManager,
        seg: &Seg,
        linedef: &LineDef,
        sidedef: &SideDef,
        front_sector: &Sector,
        back_sector: Option<&Sector>,
        rw_angle1: Angle,
        start_x: i32,
        stop_x: i32,
    ) {
        let v1 = &map.vertices[seg.v1];

        // Perpendicular distance to line
        let seg_angle = Angle((seg.angle as u32) << 16);
        let rw_normal_angle = seg_angle + Angle::ANG_90;
        let offset_angle = (rw_normal_angle - rw_angle1).to_radians();

        let dx = v1.x as f64 - camera.x;
        let dy = v1.y as f64 - camera.y;
        let hyp = (dx * dx + dy * dy).sqrt();
        let rw_distance = hyp * offset_angle.cos();

        if rw_distance.abs() <= 0.001 {
            return;
        }

        let view_angle = Angle::from_degrees(camera.angle);
        let rw_center_angle = Angle::ANG_90 + view_angle - rw_normal_angle;

        let mut rw_offset = hyp * offset_angle.sin();
        rw_offset += sidedef.texture_offset as f64 + seg.offset as f64;

        let world_top = front_sector.ceiling_height as f64 - camera.z;
        let world_bottom = front_sector.floor_height as f64 - camera.z;

        let (world_high, world_low) = if let Some(back_sec) = back_sector {
            (
                back_sec.ceiling_height as f64 - camera.z,
                back_sec.floor_height as f64 - camera.z,
            )
        } else {
            (world_top, world_bottom)
        };

        // Textures
        let mid_tex = tex_mgr.get_texture(&sidedef.mid_texture);
        let top_tex = tex_mgr.get_texture(&sidedef.top_texture);
        let bot_tex = tex_mgr.get_texture(&sidedef.bottom_texture);

        // Texture vertical origins (pegging)
        let mid_texture_mid = if linedef.flags & ML_DONTPEGBOTTOM != 0 {
            if let Some(tex) = mid_tex {
                front_sector.floor_height as f64 + tex.height as f64 - camera.z
            } else {
                worldtop_mid(world_top, sidedef)
            }
        } else {
            worldtop_mid(world_top, sidedef)
        };

        let top_texture_mid = if linedef.flags & ML_DONTPEGTOP != 0 {
            worldtop_mid(world_top, sidedef)
        } else if let Some(tex) = top_tex {
            if let Some(back_sec) = back_sector {
                back_sec.ceiling_height as f64 + tex.height as f64 - camera.z
                    + sidedef.row_offset as f64
            } else {
                worldtop_mid(world_top, sidedef)
            }
        } else {
            worldtop_mid(world_top, sidedef)
        };

        let bot_texture_mid = if linedef.flags & ML_DONTPEGBOTTOM != 0 {
            worldtop_mid(world_top, sidedef)
        } else {
            world_low + sidedef.row_offset as f64
        };

        let focal_length =
            (CENTER_X as f64) / (ANG45 as f64 / 4294967296.0 * 2.0 * std::f64::consts::PI).tan();

        // Exact DOOM markfloor / markceiling condition
        let (mark_ceiling, mark_floor) = if let Some(back_sec) = back_sector {
            let mc = world_high != world_top
                || back_sec.ceiling_pic != front_sector.ceiling_pic
                || back_sec.light_level != front_sector.light_level;
            let mf = world_low != world_bottom
                || back_sec.floor_pic != front_sector.floor_pic
                || back_sec.light_level != front_sector.light_level;
            (mc, mf)
        } else {
            (true, true)
        };

        let floor_pic = &front_sector.floor_pic;
        let ceiling_pic = &front_sector.ceiling_pic;

        for x in start_x..=stop_x {
            let xi = x as usize;
            let col_angle = PROJECTION.xtoviewangle[xi];
            let vis_angle = view_angle + col_angle;

            let norm_diff = (vis_angle - rw_normal_angle).to_radians();
            let cos_norm = norm_diff.cos().abs();
            if cos_norm <= 0.0001 {
                continue;
            }

            let dist = rw_distance.abs() / cos_norm;
            let col_angle_rad = col_angle.to_radians();
            let z = dist * col_angle_rad.cos().abs();
            if z <= 0.001 {
                continue;
            }

            let scale = focal_length / z;

            // Screen projected Y coordinates
            let top_y = (CENTER_Y as f64 - world_top * scale).round() as i32;
            let bottom_y = (CENTER_Y as f64 - world_bottom * scale).round() as i32;
            let high_y = (CENTER_Y as f64 - world_high * scale).round() as i32;
            let low_y = (CENTER_Y as f64 - world_low * scale).round() as i32;

            // Exact DOOM texture column index
            let tan_angle_idx = ((rw_center_angle + col_angle).0 >> crate::math::ANGLETOFINESHIFT)
                as usize
                & (FINEANGLES / 2 - 1);
            let tan_val = crate::math::FINETANGENT[tan_angle_idx] as f64 / (FRACUNIT as f64);
            let tex_col = (rw_offset - tan_val * rw_distance.abs()).round() as i32;

            let dist_factor = (z / 64.0).clamp(0.0, 31.0);
            let light_base = (front_sector.light_level as f64 / 8.0).clamp(0.0, 31.0);
            let colormap_idx = (31.0 - light_base + dist_factor).clamp(0.0, 31.0) as usize;

            // Mark ceiling in visplane (strictly clipped against floor_clip)
            if mark_ceiling && front_sector.ceiling_height as f64 > camera.z
                || ceiling_pic == "F_SKY1"
            {
                let c_top = self.ceiling_clip[xi] + 1;
                let c_bot = (top_y - 1).min(self.floor_clip[xi] - 1);
                if c_top <= c_bot && c_bot >= 0 && c_top < SCREEN_HEIGHT as i32 {
                    self.mark_visplane(
                        front_sector.ceiling_height,
                        ceiling_pic,
                        front_sector.light_level,
                        xi,
                        c_top.max(0) as usize,
                        c_bot.min(SCREEN_HEIGHT as i32 - 1) as usize,
                    );
                }
            }

            // Mark floor in visplane (strictly clipped against ceiling_clip)
            if mark_floor && (front_sector.floor_height as f64) < camera.z {
                let f_top = (bottom_y + 1).max(self.ceiling_clip[xi] + 1);
                let f_bot = self.floor_clip[xi] - 1;
                if f_top <= f_bot && f_bot >= 0 && f_top < SCREEN_HEIGHT as i32 {
                    self.mark_visplane(
                        front_sector.floor_height,
                        floor_pic,
                        front_sector.light_level,
                        xi,
                        f_top.max(0) as usize,
                        f_bot.min(SCREEN_HEIGHT as i32 - 1) as usize,
                    );
                }
            }

            let min_y = self.ceiling_clip[xi] + 1;
            let max_y = self.floor_clip[xi] - 1;

            if back_sector.is_none() {
                // One-sided solid wall: middle texture
                if min_y <= max_y {
                    let draw_top = top_y.max(min_y);
                    let draw_bot = bottom_y.min(max_y);

                    if draw_top <= draw_bot {
                        self.mark_depth_range(xi, draw_top, draw_bot, z);
                        if let Some(tex) = mid_tex {
                            self.draw_texture_column(
                                xi,
                                draw_top,
                                draw_bot,
                                scale,
                                mid_texture_mid,
                                tex,
                                tex_col,
                                palette,
                                colormap,
                                colormap_idx,
                                z,
                            );
                        }
                    }
                }

                // Solid wall blocks entire column
                self.ceiling_clip[xi] = SCREEN_HEIGHT as i32;
                self.floor_clip[xi] = -1;
            } else {
                // Two-sided portal wall: upper and lower tiers
                // Upper wall (if front ceiling higher than back ceiling)
                if world_high < world_top {
                    let draw_top = top_y.max(min_y);
                    let draw_bot = high_y.min(max_y);

                    if draw_top <= draw_bot {
                        self.mark_depth_range(xi, draw_top, draw_bot, z);
                        if let Some(tex) = top_tex {
                            self.draw_texture_column(
                                xi,
                                draw_top,
                                draw_bot,
                                scale,
                                top_texture_mid,
                                tex,
                                tex_col,
                                palette,
                                colormap,
                                colormap_idx,
                                z,
                            );
                        }
                        self.ceiling_clip[xi] = self.ceiling_clip[xi].max(draw_bot);
                    } else if mark_ceiling {
                        self.ceiling_clip[xi] = self.ceiling_clip[xi].max(top_y - 1);
                    }
                } else if mark_ceiling {
                    self.ceiling_clip[xi] = self.ceiling_clip[xi].max(top_y - 1);
                }

                // Lower wall (if front floor lower than back floor)
                if world_low > world_bottom {
                    let draw_top = low_y.max(min_y);
                    let draw_bot = bottom_y.min(max_y);

                    if draw_top <= draw_bot {
                        self.mark_depth_range(xi, draw_top, draw_bot, z);
                        if let Some(tex) = bot_tex {
                            self.draw_texture_column(
                                xi,
                                draw_top,
                                draw_bot,
                                scale,
                                bot_texture_mid,
                                tex,
                                tex_col,
                                palette,
                                colormap,
                                colormap_idx,
                                z,
                            );
                        }
                        self.floor_clip[xi] = self.floor_clip[xi].min(draw_top);
                    } else if mark_floor {
                        self.floor_clip[xi] = self.floor_clip[xi].min(bottom_y + 1);
                    }
                } else if mark_floor {
                    self.floor_clip[xi] = self.floor_clip[xi].min(bottom_y + 1);
                }
            }
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn draw_texture_column(
        &mut self,
        x: usize,
        y_top: i32,
        y_bot: i32,
        scale: f64,
        texture_mid: f64,
        tex: &crate::textures::Texture,
        col_idx: i32,
        palette: &Palette,
        colormap: &Colormap,
        light_idx: usize,
        depth: f64,
    ) {
        let col_data = tex.get_column(col_idx);
        let inv_scale = 1.0 / scale;

        for y in y_top..=y_bot {
            let world_y_offset = (CENTER_Y - y) as f64 * inv_scale;
            let tex_y = (texture_mid - world_y_offset).round() as i32;
            let row = tex_y.rem_euclid(tex.height as i32) as usize;

            let color_idx = col_data[row];
            let shaded = colormap.shade(light_idx, color_idx);
            let pixel = y as usize * SCREEN_WIDTH + x;
            self.framebuffer[pixel] = palette.get_color(0, shaded);
            self.depth_buffer[pixel] = self.depth_buffer[pixel].min(depth);
        }
    }

    fn mark_depth_range(&mut self, x: usize, top: i32, bottom: i32, depth: f64) {
        for y in top.max(0)..=bottom.min(SCREEN_HEIGHT as i32 - 1) {
            let pixel = y as usize * SCREEN_WIDTH + x;
            self.depth_buffer[pixel] = self.depth_buffer[pixel].min(depth);
        }
    }

    fn mark_visplane(
        &mut self,
        height: i16,
        pic_name: &str,
        light_level: i16,
        x: usize,
        top: usize,
        bottom: usize,
    ) {
        let pos = self.visplanes.iter().position(|vp| {
            vp.height == height && vp.light_level == light_level && vp.pic_name == pic_name
        });

        let vp_idx = match pos {
            Some(idx) => idx,
            None => {
                self.visplanes
                    .push(Visplane::new(height, pic_name.to_string(), light_level));
                self.visplanes.len() - 1
            }
        };

        let vp = &mut self.visplanes[vp_idx];
        vp.min_x = vp.min_x.min(x);
        vp.max_x = vp.max_x.max(x);

        let spans = &mut vp.spans[x];
        let mut first = top as u8;
        let mut last = bottom as u8;
        let mut i = 0;
        while i < spans.len() {
            let (span_top, span_bottom) = spans[i];
            if last.saturating_add(1) < span_top {
                break;
            }
            if first > span_bottom.saturating_add(1) {
                i += 1;
                continue;
            }
            first = first.min(span_top);
            last = last.max(span_bottom);
            spans.remove(i);
        }
        spans.insert(i, (first, last));
    }

    /// R_DrawPlanes
    fn draw_visplanes(
        &mut self,
        camera: &Camera,
        palette: &Palette,
        colormap: &Colormap,
        tex_mgr: &TextureManager,
    ) {
        let focal_length =
            (CENTER_X as f64) / (ANG45 as f64 / 4294967296.0 * 2.0 * std::f64::consts::PI).tan();
        let sky_tex = tex_mgr.get_texture("SKY1");

        for vp in &self.visplanes {
            if vp.min_x > vp.max_x {
                continue;
            }

            // Sky rendering
            if vp.pic_name == "F_SKY1" || vp.pic_name.starts_with("F_SKY") {
                if let Some(sky) = sky_tex {
                    for x in vp.min_x..=vp.max_x {
                        let angle_deg = camera.angle + PROJECTION.xtoviewangle[x].to_degrees();
                        let sky_col = ((angle_deg / 360.0 * sky.width as f64).round() as i32)
                            .rem_euclid(sky.width as i32)
                            as usize;
                        let col_data = sky.get_column(sky_col as i32);

                        for &(top, bot) in &vp.spans[x] {
                            for y in top..=bot {
                                let sky_row = (y as usize).min(sky.height - 1);
                                let color_idx = col_data[sky_row];
                                self.framebuffer[y as usize * SCREEN_WIDTH + x] =
                                    palette.get_color(0, color_idx);
                            }
                        }
                    }
                }
                continue;
            }

            // Flat floor / ceiling texture (64x64)
            let flat = match tex_mgr.get_flat(&vp.pic_name) {
                Some(f) => f,
                None => continue,
            };

            let plane_height = (vp.height as f64 - camera.z).abs();
            if plane_height <= 0.001 {
                continue;
            }

            for y in 0..SCREEN_HEIGHT {
                let dy = (CENTER_Y - y as i32).abs() as f64;
                if dy == 0.0 {
                    continue;
                }

                let distance = plane_height * (focal_length / dy);
                let dist_factor = (distance / 64.0).clamp(0.0, 31.0);
                let light_base = (vp.light_level as f64 / 8.0).clamp(0.0, 31.0);
                let colormap_idx = (31.0 - light_base + dist_factor).clamp(0.0, 31.0) as usize;

                for x in vp.min_x..=vp.max_x {
                    if vp.spans[x]
                        .iter()
                        .any(|&(top, bottom)| y >= top as usize && y <= bottom as usize)
                    {
                        let col_angle = PROJECTION.xtoviewangle[x];
                        let col_angle_rad = col_angle.to_radians();
                        let r = distance / col_angle_rad.cos();

                        let ray_angle = camera.angle + col_angle.to_degrees();
                        let ray_rad = ray_angle.to_radians();

                        let wx = camera.x + r * ray_rad.cos();
                        let wy = camera.y + r * ray_rad.sin();

                        let u = (wx.floor() as i32).rem_euclid(64) as usize;
                        let v = ((-wy).floor() as i32).rem_euclid(64) as usize;

                        let color_idx = flat[v * 64 + u];
                        let shaded = colormap.shade(colormap_idx, color_idx);
                        self.framebuffer[y * SCREEN_WIDTH + x] = palette.get_color(0, shaded);
                    }
                }
            }
        }
    }

    /// Interactive 2D Automap (classic Doom TAB map)
    pub fn render_automap(&mut self, map: &Map, camera: &Camera) {
        for p in self.framebuffer.iter_mut() {
            *p = 0xFF101015;
        }

        let map_scale = 0.08;
        let center_x = (self.width as f64) / 2.0;
        let center_y = (self.height as f64) / 2.0;

        for line in &map.linedefs {
            let v1 = &map.vertices[line.v1];
            let v2 = &map.vertices[line.v2];

            let x1 = center_x + (v1.x as f64 - camera.x) * map_scale;
            let y1 = center_y - (v1.y as f64 - camera.y) * map_scale;
            let x2 = center_x + (v2.x as f64 - camera.x) * map_scale;
            let y2 = center_y - (v2.y as f64 - camera.y) * map_scale;

            let color = if line.back_sidedef.is_none() {
                0xFFCC3333
            } else {
                0xFF888877
            };

            self.draw_line(x1 as i32, y1 as i32, x2 as i32, y2 as i32, color);
        }

        let px = center_x as i32;
        let py = center_y as i32;
        self.draw_circle(px, py, 3, 0xFF00FF00);

        let rad = camera.angle.to_radians();
        let hx = center_x + rad.cos() * 12.0;
        let hy = center_y - rad.sin() * 12.0;
        self.draw_line(px, py, hx as i32, hy as i32, 0xFF00FF88);
    }

    fn draw_line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: u32) {
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;

        loop {
            if x0 >= 0 && x0 < self.width as i32 && y0 >= 0 && y0 < self.height as i32 {
                self.framebuffer[y0 as usize * self.width + x0 as usize] = color;
            }
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    fn draw_circle(&mut self, cx: i32, cy: i32, r: i32, color: u32) {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r {
                    let x = cx + dx;
                    let y = cy + dy;
                    if x >= 0 && x < self.width as i32 && y >= 0 && y < self.height as i32 {
                        self.framebuffer[y as usize * self.width + x as usize] = color;
                    }
                }
            }
        }
    }
}

#[inline]
fn worldtop_mid(world_top: f64, sidedef: &SideDef) -> f64 {
    world_top + sidedef.row_offset as f64
}

fn glyph(ch: char) -> [u8; 5] {
    match ch {
        'A' => [2, 5, 7, 5, 5],
        'B' => [6, 5, 6, 5, 6],
        'C' => [3, 4, 4, 4, 3],
        'D' => [6, 5, 5, 5, 6],
        'E' => [7, 4, 6, 4, 7],
        'F' => [7, 4, 6, 4, 4],
        'G' => [3, 4, 5, 5, 3],
        'H' => [5, 5, 7, 5, 5],
        'I' => [7, 2, 2, 2, 7],
        'J' => [1, 1, 1, 5, 2],
        'K' => [5, 5, 6, 5, 5],
        'L' => [4, 4, 4, 4, 7],
        'M' => [5, 7, 7, 5, 5],
        'N' => [5, 7, 7, 7, 5],
        'O' => [2, 5, 5, 5, 2],
        'P' => [6, 5, 6, 4, 4],
        'Q' => [2, 5, 5, 3, 1],
        'R' => [6, 5, 6, 5, 5],
        'S' => [3, 4, 2, 1, 6],
        'T' => [7, 2, 2, 2, 2],
        'U' => [5, 5, 5, 5, 7],
        'V' => [5, 5, 5, 5, 2],
        'W' => [5, 5, 7, 7, 5],
        'X' => [5, 5, 2, 5, 5],
        'Y' => [5, 5, 2, 2, 2],
        'Z' => [7, 1, 2, 4, 7],
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [6, 1, 2, 4, 7],
        '3' => [6, 1, 2, 1, 6],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 6, 1, 6],
        '6' => [3, 4, 7, 5, 7],
        '7' => [7, 1, 2, 2, 2],
        '8' => [7, 5, 2, 5, 7],
        '9' => [7, 5, 7, 1, 6],
        ':' => [0, 2, 0, 2, 0],
        '.' => [0, 0, 0, 0, 2],
        '-' => [0, 0, 7, 0, 0],
        _ => [0; 5],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_solid_segs_clipping() {
        let mut renderer = Renderer::new();
        renderer.clear_frame();

        assert!(!renderer.is_all_occluded());

        let visible = renderer.clip_solid_wall_segment(50, 100);
        assert_eq!(visible, vec![(50, 100)]);

        let occluded = renderer.clip_solid_wall_segment(60, 90);
        assert!(
            occluded.is_empty(),
            "Segment inside solid range must be occluded"
        );

        let partial = renderer.clip_solid_wall_segment(90, 120);
        assert_eq!(partial, vec![(101, 120)]);

        renderer.clip_solid_wall_segment(0, 49);
        renderer.clip_solid_wall_segment(121, 319);

        assert!(
            renderer.is_all_occluded(),
            "Full screen should now be occluded"
        );
    }

    #[test]
    fn test_e1m1_frame_render_correctness() {
        use crate::game::{Game, ShotResult};
        use crate::map::Map;
        use crate::palette::{Colormap, Palette};
        use crate::textures::TextureManager;
        use crate::wad::Wad;

        let path = if std::path::Path::new("DOOM1.WAD").exists() {
            "DOOM1.WAD"
        } else if std::path::Path::new("../DOOM1.WAD").exists() {
            "../DOOM1.WAD"
        } else {
            return;
        };

        let wad = Wad::open(path).expect("Failed to open WAD");
        let palette = Palette::from_playpal(wad.get_lump("PLAYPAL").unwrap()).unwrap();
        let colormap = Colormap::from_colormap(wad.get_lump("COLORMAP").unwrap()).unwrap();
        let tex_mgr = TextureManager::load(&wad).expect("Failed to load textures");
        let map = Map::load(&wad, "E1M1").expect("Failed to load E1M1");

        let player_start = map.things.iter().find(|t| t.kind == 1).unwrap();
        let camera = Camera {
            x: player_start.x as f64,
            y: player_start.y as f64,
            z: 41.0,
            angle: player_start.angle as f64,
        };

        let mut renderer = Renderer::new();
        renderer.render_frame(&map, &camera, &palette, &colormap, &tex_mgr);
        let mut game = Game::new(&map, &wad);
        assert_eq!(
            game.total, 30,
            "E1M1 should track all 29 map monsters plus its opening guard"
        );
        game.kills = 3;
        assert!(!game.all_dead(), "Three kills must not end E1M1");
        game.kills = 0;
        assert!(
            !game.sprites.is_empty(),
            "Monster sprites should load from the WAD"
        );
        let world_only = renderer.framebuffer.clone();
        renderer.depth_buffer.fill(1.0);
        renderer.draw_enemies(&camera, &game, &palette, &colormap);
        assert_eq!(
            renderer.framebuffer, world_only,
            "Near wall depth must hide enemy sprites"
        );
        renderer.depth_buffer.fill(f64::INFINITY);
        renderer.draw_enemies(&camera, &game, &palette, &colormap);
        assert_ne!(
            renderer.framebuffer, world_only,
            "Visible enemies should draw in front of open space"
        );
        renderer.draw_classic_hud(&wad, &palette);
        renderer.draw_game_overlay(&game, &map, "E1M1", false, &palette);
        let starting_ammo = game.ammo;
        assert_eq!(
            game.fire(&map, camera.x, camera.y, camera.angle),
            ShotResult::Kill
        );
        assert_eq!(game.ammo, starting_ammo - 1, "Firing should consume ammo");
        assert!(
            game.kills > 0,
            "The opening guard should be hittable from spawn"
        );

        assert!(
            !renderer.visplanes.is_empty(),
            "Visplanes must be populated"
        );
        println!(
            "E1M1 Start Visplanes generated: {}",
            renderer.visplanes.len()
        );

        let mut unique_colors = std::collections::HashSet::new();
        for &pixel in &renderer.framebuffer {
            unique_colors.insert(pixel);
        }
        println!(
            "E1M1 Start Framebuffer unique colors rendered: {}",
            unique_colors.len()
        );
        assert!(
            unique_colors.len() > 50,
            "Scene must have rich color variety from textures and lighting"
        );

        let mut ppm = format!("P6\n{} {}\n255\n", SCREEN_WIDTH, SCREEN_HEIGHT).into_bytes();
        for &pixel in &renderer.framebuffer {
            let r = ((pixel >> 16) & 0xFF) as u8;
            let g = ((pixel >> 8) & 0xFF) as u8;
            let b = (pixel & 0xFF) as u8;
            ppm.push(r);
            ppm.push(g);
            ppm.push(b);
        }
        std::fs::write("e1m1_rendered_test.ppm", ppm).expect("Failed to write PPM");
        println!("Successfully generated e1m1_rendered_test.ppm");
    }
}
