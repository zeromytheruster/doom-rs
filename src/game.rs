use crate::map::{KeyColor, Keys, Map, Thing};
use crate::patch::Picture;
use crate::wad::Wad;
use std::collections::HashMap;

pub struct Enemy {
    pub x: f64,
    pub y: f64,
    pub kind: u16,
    pub health: i32,
    pub attack_cooldown: u16,
    pub alive: bool,
}

pub struct Pickup {
    pub x: f64,
    pub y: f64,
    pub kind: u16,
    pub available: bool,
}

pub struct Game {
    pub enemies: Vec<Enemy>,
    pub pickups: Vec<Pickup>,
    pub sprites: HashMap<u16, Picture>,
    pub health: i32,
    pub ammo: i32,
    pub kills: usize,
    pub total: usize,
    pub message_timer: u16,
    pub notification: Option<&'static str>,
    pub keys: Keys,
    pub player_damage_cooldown: u16,
    pub hazard_cooldown: u16,
    pub won: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotResult {
    Empty,
    Miss,
    Hit,
    Kill,
}

fn monster_stats(kind: u16) -> Option<(i32, &'static str)> {
    match kind {
        3004 => Some((20, "POSS")),
        9 => Some((30, "SPOS")),
        3001 => Some((60, "TROO")),
        3002 | 58 => Some((150, "SARG")),
        3003 => Some((1000, "BOSS")),
        3005 => Some((400, "HEAD")),
        3006 => Some((100, "SKUL")),
        _ => None,
    }
}

fn is_pickup_kind(kind: u16) -> bool {
    matches!(kind, 5 | 6 | 13 | 38 | 39 | 40 | 2007 | 2048 | 2011 | 2014)
}

/// Items use rotation frame 0, unlike monsters which start at frame 1.
fn pickup_sprite_lump(kind: u16) -> Option<&'static str> {
    match kind {
        5 => Some("BKEYA0"),
        6 => Some("YKEYA0"),
        13 => Some("RKEYA0"),
        38 => Some("BSKUA0"),
        39 => Some("YSKUA0"),
        40 => Some("RSKUA0"),
        2007 => Some("CLIPA0"),
        2048 => Some("AMMOA0"),
        2011 => Some("STIMA0"),
        2014 => Some("BON1A0"),
        _ => None,
    }
}

impl Game {
    pub fn new(map: &Map, wad: &Wad) -> Self {
        let mut enemies = Vec::new();
        let mut pickups = Vec::new();
        let mut sprites = HashMap::new();
        for thing in &map.things {
            if is_pickup_kind(thing.kind) && thing.flags & 0x0007 != 0 {
                pickups.push(Pickup {
                    x: thing.x as f64,
                    y: thing.y as f64,
                    kind: thing.kind,
                    available: true,
                });
                if let Some(lump) = pickup_sprite_lump(thing.kind) {
                    if let Some(data) = wad.get_lump(lump) {
                        if let Ok(picture) = Picture::from_bytes(data) {
                            sprites.insert(thing.kind, picture);
                        }
                    }
                }
            }
            let Some((health, sprite)) = monster_stats(thing.kind) else {
                continue;
            };
            // Things marked for at least one skill level are eligible to spawn.
            if thing.flags & 0x0007 == 0 {
                continue;
            }
            enemies.push(Enemy {
                x: thing.x as f64,
                y: thing.y as f64,
                kind: thing.kind,
                health,
                attack_cooldown: 30,
                alive: true,
            });
            let lump_name = format!("{}A1", sprite);
            if let Some(data) = wad.get_lump(&lump_name) {
                if let Ok(picture) = Picture::from_bytes(data) {
                    sprites.insert(thing.kind, picture);
                }
            }
        }
        // Put an immediate guard patrol in the opening sightline. The stock
        // map's first encounter is far down a blocked corridor, which makes
        // this playable port look like an empty renderer demo at spawn.
        if map.name == "E1M1" {
            if let Some(start) = map.things.iter().find(|thing| thing.kind == 1) {
                let angle = (start.angle as f64).to_radians();
                let (x, y) = (
                    start.x as f64 + angle.cos() * 256.0,
                    start.y as f64 + angle.sin() * 256.0,
                );
                if map.can_occupy(x, y, 16.0)
                    && map.has_line_of_sight(start.x as f64, start.y as f64, x, y)
                {
                    enemies.push(Enemy {
                        x,
                        y,
                        kind: 3004,
                        health: 20,
                        attack_cooldown: 30,
                        alive: true,
                    });
                    if let std::collections::hash_map::Entry::Vacant(entry) = sprites.entry(3004) {
                        if let Some(data) = wad.get_lump("POSSA1") {
                            if let Ok(picture) = Picture::from_bytes(data) {
                                entry.insert(picture);
                            }
                        }
                    }
                }
            }
        }
        let total = enemies.len();
        Self {
            enemies,
            pickups,
            sprites,
            health: 100,
            ammo: 50,
            kills: 0,
            total,
            message_timer: 240,
            notification: None,
            keys: Keys::default(),
            player_damage_cooldown: 0,
            hazard_cooldown: 0,
            won: false,
        }
    }

    pub fn all_dead(&self) -> bool {
        self.kills == self.total
    }

    /// True when the map contains bosses and every one of them is dead.
    pub fn bosses_dead(&self) -> bool {
        let mut has_boss = false;
        for enemy in &self.enemies {
            if enemy.kind == 3003 {
                has_boss = true;
                if enemy.alive {
                    return false;
                }
            }
        }
        has_boss
    }

    /// Applies damage from nukage, slime, and the E1M8 exit floor.
    pub fn apply_sector_damage(&mut self, map: &Map, x: f64, y: f64) -> bool {
        if self.health <= 0 {
            return false;
        }
        let (period, damage) = match map.sector_special_at(x, y) {
            5 => (32, 10),
            7 => (32, 5),
            4 | 11 | 16 => (32, 20),
            _ => {
                self.hazard_cooldown = 0;
                return false;
            }
        };
        if self.hazard_cooldown > 0 {
            self.hazard_cooldown -= 1;
            return false;
        }
        self.hazard_cooldown = period;
        self.health = (self.health - damage).max(0);
        true
    }

    pub fn fire(&mut self, map: &Map, camera_x: f64, camera_y: f64, angle: f64) -> ShotResult {
        if self.ammo <= 0 || self.health <= 0 {
            return ShotResult::Empty;
        }
        self.ammo -= 1;
        let mut target = None;
        let mut closest = 768.0;
        for (i, enemy) in self.enemies.iter().enumerate().filter(|(_, e)| e.alive) {
            let dx = enemy.x - camera_x;
            let dy = enemy.y - camera_y;
            let distance = (dx * dx + dy * dy).sqrt();
            if !map.has_line_of_sight(camera_x, camera_y, enemy.x, enemy.y) {
                continue;
            }
            let target_angle = dy.atan2(dx).to_degrees();
            let difference = (target_angle - angle + 180.0).rem_euclid(360.0) - 180.0;
            // Doom's pistol hitscan has a generous aim assist, with distance
            // reducing the horizontal tolerance.
            let tolerance = (8.0 + 240.0 / distance.max(1.0)).min(14.0);
            if difference.abs() <= tolerance && distance < closest {
                closest = distance;
                target = Some(i);
            }
        }
        if let Some(i) = target {
            let enemy = &mut self.enemies[i];
            enemy.health -= 20;
            if enemy.health <= 0 {
                enemy.alive = false;
                self.kills += 1;
                self.message_timer = 70;
                self.notification = None;
                ShotResult::Kill
            } else {
                ShotResult::Hit
            }
        } else {
            ShotResult::Miss
        }
    }

    pub fn tick(&mut self, map: &Map, player_x: f64, player_y: f64) {
        if self.message_timer > 0 {
            self.message_timer -= 1;
            if self.message_timer == 0 {
                self.notification = None;
            }
        }
        if self.health <= 0 {
            return;
        }
        self.player_damage_cooldown = self.player_damage_cooldown.saturating_sub(1);
        for pickup in self.pickups.iter_mut().filter(|p| p.available) {
            if (pickup.x - player_x).hypot(pickup.y - player_y) < 32.0 {
                let collected = match pickup.kind {
                    2007 => {
                        self.ammo = (self.ammo + 10).min(200);
                        true
                    }
                    2048 => {
                        self.ammo = (self.ammo + 50).min(200);
                        true
                    }
                    2014 if self.health < 100 => {
                        self.health = (self.health + 10).min(100);
                        true
                    }
                    2011 if self.health < 100 => {
                        self.health = (self.health + 25).min(100);
                        true
                    }
                    5 | 38 => {
                        self.keys.grant(KeyColor::Blue);
                        self.notification = Some("PICKED UP THE BLUE KEY");
                        true
                    }
                    6 | 39 => {
                        self.keys.grant(KeyColor::Yellow);
                        self.notification = Some("PICKED UP THE YELLOW KEY");
                        true
                    }
                    13 | 40 => {
                        self.keys.grant(KeyColor::Red);
                        self.notification = Some("PICKED UP THE RED KEY");
                        true
                    }
                    _ => false,
                };
                if collected {
                    pickup.available = false;
                    self.message_timer = 45;
                    crate::audio::play("pickup");
                }
            }
        }
        for enemy in self.enemies.iter_mut().filter(|e| e.alive) {
            if enemy.attack_cooldown > 0 {
                enemy.attack_cooldown -= 1;
            }
            let dx = player_x - enemy.x;
            let dy = player_y - enemy.y;
            let distance = (dx * dx + dy * dy).sqrt();
            let visible = map.has_line_of_sight(player_x, player_y, enemy.x, enemy.y);
            if distance < 40.0 {
                if visible && enemy.attack_cooldown == 0 && self.player_damage_cooldown == 0 {
                    self.health = (self.health - 5).max(0);
                    enemy.attack_cooldown = 30;
                    self.player_damage_cooldown = 45;
                }
            } else if distance < 720.0 {
                let speed = if matches!(enemy.kind, 3002 | 58) {
                    2.0
                } else {
                    1.25
                };
                let nx = enemy.x + dx / distance * speed;
                let ny = enemy.y + dy / distance * speed;
                if map.can_occupy(nx, enemy.y, 16.0) {
                    enemy.x = nx;
                }
                if map.can_occupy(enemy.x, ny, 16.0) {
                    enemy.y = ny;
                }
                if visible
                    && distance < 320.0
                    && enemy.attack_cooldown == 0
                    && self.player_damage_cooldown == 0
                {
                    self.health = (self.health - 2).max(0);
                    enemy.attack_cooldown = 50;
                    self.player_damage_cooldown = 45;
                }
            }
        }
    }

    pub fn reset_level(&mut self, map: &Map, wad: &Wad) {
        *self = Self::new(map, wad);
    }

    pub fn advance_level(&mut self, map: &Map, wad: &Wad) {
        let health = self.health;
        let ammo = self.ammo;
        let keys = self.keys;
        *self = Self::new(map, wad);
        self.health = health;
        self.ammo = ammo;
        self.keys = keys;
    }
}

pub fn player_start(map: &Map) -> Option<&Thing> {
    map.things.iter().find(|thing| thing.kind == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_and_ammo_carry_into_the_next_map() {
        let path = if std::path::Path::new("DOOM1.WAD").exists() {
            "DOOM1.WAD"
        } else {
            "../DOOM1.WAD"
        };
        let wad = Wad::open(path).expect("open test WAD");
        let first = Map::load(&wad, "E1M1").expect("load E1M1");
        let second = Map::load(&wad, "E1M2").expect("load E1M2");
        let mut game = Game::new(&first, &wad);
        game.health = 47;
        game.ammo = 6;
        game.advance_level(&second, &wad);
        assert_eq!(game.health, 47);
        assert_eq!(game.ammo, 6);
        assert_eq!(game.kills, 0);
    }

    #[test]
    fn key_pickups_fill_the_inventory_and_carry_between_levels() {
        let path = if std::path::Path::new("DOOM1.WAD").exists() {
            "DOOM1.WAD"
        } else {
            "../DOOM1.WAD"
        };
        let wad = Wad::open(path).expect("open test WAD");
        let map = Map::load(&wad, "E1M2").expect("load E1M2");
        let key = map
            .things
            .iter()
            .find(|thing| thing.kind == 13)
            .expect("E1M2 has a red keycard");
        let mut game = Game::new(&map, &wad);
        game.tick(&map, key.x as f64, key.y as f64);
        assert!(game.keys.red, "walking over the red key should grant it");

        let next = Map::load(&wad, "E1M3").expect("load E1M3");
        game.advance_level(&next, &wad);
        assert!(
            game.keys.red,
            "keys should stay in the inventory when changing levels"
        );
    }

    #[test]
    fn nearby_enemies_cannot_damage_the_player_every_frame() {
        let path = if std::path::Path::new("DOOM1.WAD").exists() {
            "DOOM1.WAD"
        } else {
            "../DOOM1.WAD"
        };
        let wad = Wad::open(path).expect("open test WAD");
        let map = Map::load(&wad, "E1M1").expect("load E1M1");
        let start = player_start(&map).expect("player start");
        let mut game = Game::new(&map, &wad);
        game.enemies.retain(|enemy| {
            enemy.kind == 3004 && (enemy.x - start.x as f64).hypot(enemy.y - start.y as f64) < 300.0
        });
        assert_eq!(game.enemies.len(), 1, "keep only the opening guard");
        game.enemies[0].x = start.x as f64 + 20.0;
        game.enemies[0].y = start.y as f64;
        for _ in 0..40 {
            game.tick(&map, start.x as f64, start.y as f64);
        }
        assert_eq!(
            game.health, 95,
            "the guard attacks after a short windup, then waits for its cooldown"
        );
    }
}
