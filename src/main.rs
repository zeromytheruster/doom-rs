#![allow(dead_code, unused_variables)]

mod audio;
mod game;
mod map;
mod math;
mod palette;
mod patch;
mod render;
mod textures;
mod wad;

use game::{player_start, Game, ShotResult};
use map::{KeyColor, Map, UseResult};
use minifb::{Key, Window, WindowOptions};
use palette::{Colormap, Palette};
use render::{Camera, Renderer, SCREEN_HEIGHT, SCREEN_WIDTH};
use std::time::Instant;
use textures::TextureManager;
use wad::Wad;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("================================================");
    println!("      DOOM-RS: THE RUST REWRITE OF DOOM         ");
    println!("================================================");

    let wad_path = if std::path::Path::new("DOOM1.WAD").exists() {
        "DOOM1.WAD"
    } else if std::path::Path::new("../DOOM1.WAD").exists() {
        "../DOOM1.WAD"
    } else {
        "DOOM1.WAD"
    };

    println!("-> Loading WAD: {}", wad_path);
    let wad = Wad::open(wad_path)?;
    println!(
        "   Type: {:?}, Total lumps: {}",
        wad.wad_type,
        wad.lumps.len()
    );

    // PLAYPAL & COLORMAP
    println!("-> Loading palettes and light maps...");
    let playpal_data = wad.get_lump("PLAYPAL").ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "PLAYPAL lump was not found in the WAD file",
        )
    })?;
    let palette = Palette::from_playpal(playpal_data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let colormap_data = wad.get_lump("COLORMAP").ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "COLORMAP lump was not found in the WAD file",
        )
    })?;
    let colormap = Colormap::from_colormap(colormap_data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    // Wall textures and floor flats
    println!("-> Loading textures and flats (PNAMES, TEXTURE1, Flats)...");
    let tex_mgr = TextureManager::load(&wad)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    println!(
        "   Wall textures loaded: {}, floor flats loaded: {}",
        tex_mgr.textures.len(),
        tex_mgr.flats.len()
    );

    // Start on E1M1 (Knee-Deep in the Dead - Hangar)
    let mut map_name = "E1M1".to_string();
    println!("-> Loading map: {}", map_name);
    let mut map = Map::load(&wad, &map_name)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    println!(
        "   Vertices: {}, linedefs: {}, sidedefs: {}, sectors: {}, nodes: {}, things: {}",
        map.vertices.len(),
        map.linedefs.len(),
        map.sidedefs.len(),
        map.sectors.len(),
        map.nodes.len(),
        map.things.len()
    );

    // Find player 1's starting position (Thing type = 1)
    let mut camera = camera_for_map(&map);
    println!(
        "-> Player start: X={:.0}, Y={:.0}, angle={:.0}°",
        camera.x, camera.y, camera.angle
    );

    // Create the window (320x200 framebuffer at 3x scale)
    let scale_factor = 3;
    let window_w = SCREEN_WIDTH * scale_factor;
    let window_h = SCREEN_HEIGHT * scale_factor;

    let mut window = Window::new(
        "DOOM [Rust Edition] - E1M1 Hangar | TAB: Map, WASD: Move, E: Use, Arrows: Turn",
        window_w,
        window_h,
        WindowOptions {
            resize: true,
            scale: minifb::Scale::X1,
            ..WindowOptions::default()
        },
    )?;

    // Doom's 35 Hz tick rate
    window.set_target_fps(35);

    let mut renderer = Renderer::new();
    let mut game = Game::new(&map, &wad);
    let move_speed = 12.0;
    let turn_speed = 4.0;

    let mut tab_pressed_last = false;
    let mut enter_pressed_last = false;
    let mut use_pressed_last = false;
    let mut exit_pressed_last = false;
    let mut restart_pressed_last = false;
    let mut fire_cooldown = 0u8;
    let mut muzzle_flash = 0u8;
    let mut last_fps_print = Instant::now();
    let mut frame_count = 0;
    let mut last_x = camera.x;
    let mut last_y = camera.y;

    println!("\n>>> DOOM-RS IS RUNNING! <<<");
    println!("Controls:");
    println!("  [W / S]   : Move forward / backward");
    println!("  [A / D]   : Strafe left / right");
    println!("  [Left / Right] : Turn");
    println!("  [SPACE]   : Fire");
    println!("  [E]       : Use doors, switches, lifts, and keyed doors");
    println!("  [F]       : Advance at an exit line");
    println!("  [ENTER]   : Skip the exit after all enemies are cleared");
    println!("  [TAB]     : Toggle automap");
    println!("  [ESC]     : Quit\n");

    while window.is_open() && !window.is_key_down(Key::Escape) {
        let prev_x = last_x;
        let prev_y = last_y;
        let mut requested_exit: Option<bool> = None;

        // Toggle the automap with TAB
        let tab_down = window.is_key_down(Key::Tab);
        if tab_down && !tab_pressed_last {
            renderer.show_automap = !renderer.show_automap;
        }
        tab_pressed_last = tab_down;

        let enter_down = window.is_key_down(Key::Enter);
        let use_down = window.is_key_down(Key::E);
        let exit_down = window.is_key_down(Key::F);
        let restart_down = window.is_key_down(Key::R);
        let exit_kind = map.nearby_exit(camera.x, camera.y, 32.0);

        if use_down && !use_pressed_last && game.health > 0 {
            match map.use_line(camera.x, camera.y, camera.angle, game.keys) {
                UseResult::Exit { secret } => requested_exit = Some(secret),
                UseResult::Locked { color } => {
                    game.notification = Some(match color {
                        KeyColor::Blue => "BLUE KEY REQUIRED",
                        KeyColor::Yellow => "YELLOW KEY REQUIRED",
                        KeyColor::Red => "RED KEY REQUIRED",
                    });
                    game.message_timer = 70;
                }
                UseResult::Used | UseResult::Nothing => {}
            }
        }
        if exit_down && !exit_pressed_last && exit_kind.is_some() {
            requested_exit = exit_kind;
        }
        if enter_down && !enter_pressed_last && game.all_dead() {
            requested_exit = Some(false);
        }
        enter_pressed_last = enter_down;
        use_pressed_last = use_down;
        exit_pressed_last = exit_down;

        // Turning
        if window.is_key_down(Key::Left) {
            camera.angle += turn_speed;
            if camera.angle >= 360.0 {
                camera.angle -= 360.0;
            }
        }
        if window.is_key_down(Key::Right) {
            camera.angle -= turn_speed;
            if camera.angle < 0.0 {
                camera.angle += 360.0;
            }
        }

        // Forward / backward movement and strafing
        let rad = camera.angle.to_radians();
        let cos_a = rad.cos();
        let sin_a = rad.sin();

        let mut dx = 0.0;
        let mut dy = 0.0;

        if window.is_key_down(Key::W) || window.is_key_down(Key::Up) {
            dx += cos_a * move_speed;
            dy += sin_a * move_speed;
        }
        if window.is_key_down(Key::S) || window.is_key_down(Key::Down) {
            dx -= cos_a * move_speed;
            dy -= sin_a * move_speed;
        }
        if window.is_key_down(Key::A) {
            dx -= sin_a * move_speed;
            dy += cos_a * move_speed;
        }
        if window.is_key_down(Key::D) {
            dx += sin_a * move_speed;
            dy -= cos_a * move_speed;
        }
        let requested_distance = dx.hypot(dy);
        if requested_distance > move_speed {
            let scale = move_speed / requested_distance;
            dx *= scale;
            dy *= scale;
        }

        // Resolve each axis separately so the player can slide along walls.
        // Doom's player radius is 16 map units.
        let player_radius = 16.0;
        if map.can_occupy(camera.x + dx, camera.y, player_radius) {
            camera.x += dx;
        }
        if map.can_occupy(camera.x, camera.y + dy, player_radius) {
            camera.y += dy;
        }

        // Keep the eye position tied to the sector under the player.
        if let Some(sector) = map.sector_at(camera.x, camera.y) {
            camera.z = sector.floor_height as f64 + 41.0;
        }

        // E1M8: the Baron of Hell room opens when the bosses die.
        if map.name == "E1M8" && game.bosses_dead() {
            map.trigger_boss_special();
        }

        // Advance doors, floors, lifts, lights, and walk-over triggers.
        if let Some((teleport_x, teleport_y, teleport_angle)) =
            map.tick_specials(camera.x, camera.y, prev_x, prev_y)
        {
            camera.x = teleport_x;
            camera.y = teleport_y;
            camera.angle = teleport_angle;
            if let Some(sector) = map.sector_at(camera.x, camera.y) {
                camera.z = sector.floor_height as f64 + 41.0;
            }
        }
        if let Some(secret) = map.take_exit_request() {
            requested_exit = Some(secret);
        }

        let fire_down = window.is_key_down(Key::Space);
        if fire_down && fire_cooldown == 0 {
            match game.fire(&map, camera.x, camera.y, camera.angle) {
                ShotResult::Empty => {}
                ShotResult::Miss => {
                    fire_cooldown = 12;
                    muzzle_flash = 2;
                    audio::play("pistol");
                }
                ShotResult::Hit => {
                    fire_cooldown = 12;
                    muzzle_flash = 2;
                    audio::play("pistol_hit");
                }
                ShotResult::Kill => {
                    fire_cooldown = 12;
                    muzzle_flash = 2;
                    audio::play("pistol_kill");
                }
            }
        }
        fire_cooldown = fire_cooldown.saturating_sub(1);
        let health_before_tick = game.health;
        game.tick(&map, camera.x, camera.y);
        let hazard_damage = game.apply_sector_damage(&map, camera.x, camera.y);
        if hazard_damage || game.health < health_before_tick {
            audio::play(if game.health == 0 { "death" } else { "hurt" });
        }
        // E1M8 exits through a super-damage floor once the player is nearly dead.
        if map.sector_special_at(camera.x, camera.y) == 11 && game.health <= 10 {
            requested_exit = Some(false);
        }

        if restart_down && !restart_pressed_last && game.health <= 0 {
            map = Map::load(&wad, &map_name)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            game.reset_level(&map, &wad);
            camera = camera_for_map(&map);
            fire_cooldown = 0;
            muzzle_flash = 0;
        }
        restart_pressed_last = restart_down;

        if let Some(secret) = requested_exit {
            let in_exit_sector = map.sector_special_at(camera.x, camera.y) == 11;
            if game.health > 0 || in_exit_sector {
                advance_map(
                    secret,
                    &mut map_name,
                    &mut map,
                    &mut game,
                    &mut camera,
                    &wad,
                )?;
                fire_cooldown = 0;
                muzzle_flash = 0;
            }
        }

        last_x = camera.x;
        last_y = camera.y;

        // Draw the frame
        renderer.render_frame(&map, &camera, &palette, &colormap, &tex_mgr);
        if !renderer.show_automap {
            renderer.draw_pickups(&camera, &game, &palette, &colormap);
            renderer.draw_enemies(&camera, &game, &palette, &colormap);
            renderer.draw_classic_hud(&wad, &palette);
            if muzzle_flash > 0 {
                renderer.draw_muzzle_flash(&wad, &palette);
                muzzle_flash -= 1;
            }
            renderer.draw_game_overlay(
                &game,
                &map,
                &map_name,
                exit_kind.is_some() || map.sector_special_at(camera.x, camera.y) == 11,
                &palette,
            );
        }

        // Present the framebuffer
        window.update_with_buffer(&renderer.framebuffer, SCREEN_WIDTH, SCREEN_HEIGHT)?;

        frame_count += 1;
        if last_fps_print.elapsed().as_secs() >= 5 {
            let fps = frame_count as f64 / last_fps_print.elapsed().as_secs_f64();
            println!(
                "Tick rate: {:.1} fps | Camera: X={:.0}, Y={:.0}, Z={:.0}, angle={:.1}°",
                fps, camera.x, camera.y, camera.z, camera.angle
            );
            frame_count = 0;
            last_fps_print = Instant::now();
        }
    }

    println!("DOOM-RS closed. Rip and Tear!");
    Ok(())
}

fn advance_map(
    secret_exit: bool,
    map_name: &mut String,
    map: &mut Map,
    game: &mut Game,
    camera: &mut Camera,
    wad: &Wad,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(next_name) = next_episode_map(map_name, secret_exit) else {
        game.won = true;
        return Ok(());
    };
    if wad.find_lump_index(next_name).is_none() {
        game.won = true;
        return Ok(());
    }
    *map_name = next_name.to_string();
    *map = Map::load(wad, map_name)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    game.advance_level(map, wad);
    *camera = camera_for_map(map);
    Ok(())
}

fn next_episode_map(current: &str, secret_exit: bool) -> Option<&'static str> {
    if current == "E1M3" && secret_exit {
        return Some("E1M9");
    }
    match current {
        "E1M1" => Some("E1M2"),
        "E1M2" => Some("E1M3"),
        "E1M3" => Some("E1M4"),
        "E1M4" => Some("E1M5"),
        "E1M5" => Some("E1M6"),
        "E1M6" => Some("E1M7"),
        "E1M7" => Some("E1M8"),
        "E1M8" => None,
        "E1M9" => Some("E1M4"),
        _ => None,
    }
}

fn camera_for_map(map: &Map) -> Camera {
    let start = player_start(map).cloned().unwrap_or(map::Thing {
        x: 1056,
        y: -3616,
        angle: 90,
        kind: 1,
        flags: 7,
    });
    let mut camera = Camera {
        x: start.x as f64,
        y: start.y as f64,
        z: 41.0,
        angle: start.angle as f64,
    };
    if let Some(sector) = map.sector_at(camera.x, camera.y) {
        camera.z = sector.floor_height as f64 + 41.0;
    }
    camera
}

#[cfg(test)]
mod tests {
    use super::next_episode_map;

    #[test]
    fn episode_exits_follow_the_full_map_order_and_secret_route() {
        let route = [
            ("E1M1", Some("E1M2")),
            ("E1M2", Some("E1M3")),
            ("E1M3", Some("E1M4")),
            ("E1M4", Some("E1M5")),
            ("E1M5", Some("E1M6")),
            ("E1M6", Some("E1M7")),
            ("E1M7", Some("E1M8")),
            ("E1M8", None),
            ("E1M9", Some("E1M4")),
        ];
        for (map, expected) in route {
            assert_eq!(next_episode_map(map, false), expected, "{map}");
        }
        assert_eq!(next_episode_map("E1M3", true), Some("E1M9"));
    }
}
