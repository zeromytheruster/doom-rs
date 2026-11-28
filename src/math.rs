//! Fixed point 16.16 math, BAM trigonometry, and DOOM perspective projection tables.
//! Implements Carmack's exact partition checks, angle conversions, and projection mappings.

use std::f64::consts::PI;

pub const FRACBITS: i32 = 16;
pub const FRACUNIT: i32 = 1 << FRACBITS; // 65536

pub const FINEANGLES: usize = 8192;
pub const FINEMASK: usize = FINEANGLES - 1;
pub const ANGLETOFINESHIFT: u32 = 19; // 32 - 13

pub const ANG45: u32 = 0x20000000;
pub const ANG90: u32 = 0x40000000;
pub const ANG180: u32 = 0x80000000;
pub const ANG270: u32 = 0xC0000000;

pub const SCREENWIDTH: usize = 320;
pub const SCREENHEIGHT: usize = 200;

#[inline]
pub fn fixed_mul(a: i32, b: i32) -> i32 {
    (((a as i64) * (b as i64)) >> FRACBITS) as i32
}

#[inline]
pub fn fixed_div(a: i32, b: i32) -> i32 {
    if b == 0 {
        if a >= 0 {
            i32::MAX
        } else {
            i32::MIN
        }
    } else {
        let c = ((a as i64) << FRACBITS) / (b as i64);
        c.clamp(i32::MIN as i64, i32::MAX as i64) as i32
    }
}

#[inline]
pub fn to_fixed(val: f64) -> i32 {
    (val * FRACUNIT as f64) as i32
}

#[inline]
pub fn to_f64(fixed: i32) -> f64 {
    fixed as f64 / FRACUNIT as f64
}

/// Binary Angle Measurement (BAM).
/// 0 is East (0 rad), 0x40000000 is North (PI/2),
/// 0x80000000 is West (PI), 0xC0000000 is South (3*PI/2).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Angle(pub u32);

impl Angle {
    pub const ZERO: Angle = Angle(0);
    pub const ANG_45: Angle = Angle(ANG45);
    pub const ANG_90: Angle = Angle(ANG90);
    pub const ANG_180: Angle = Angle(ANG180);
    pub const ANG_270: Angle = Angle(ANG270);

    pub fn from_degrees(deg: f64) -> Self {
        let norm = deg.rem_euclid(360.0);
        let bam = (norm / 360.0 * 4294967296.0) as u32;
        Angle(bam)
    }

    pub fn to_degrees(self) -> f64 {
        self.0 as f64 * 360.0 / 4294967296.0
    }

    pub fn to_radians(self) -> f64 {
        self.0 as f64 * (2.0 * PI) / 4294967296.0
    }

    #[inline]
    pub fn to_fine(self) -> usize {
        ((self.0 >> ANGLETOFINESHIFT) as usize) & FINEMASK
    }

    pub fn sin(self) -> i32 {
        FINESINE[self.to_fine()]
    }

    pub fn cos(self) -> i32 {
        // Cosine is sine shifted by 90 degrees (FINEANGLES / 4 = 2048)
        FINECOSINE[self.to_fine()]
    }
}

impl std::ops::Add for Angle {
    type Output = Angle;
    #[inline]
    fn add(self, rhs: Angle) -> Angle {
        Angle(self.0.wrapping_add(rhs.0))
    }
}

impl std::ops::Sub for Angle {
    type Output = Angle;
    #[inline]
    fn sub(self, rhs: Angle) -> Angle {
        Angle(self.0.wrapping_sub(rhs.0))
    }
}

impl std::ops::Neg for Angle {
    type Output = Angle;
    #[inline]
    fn neg(self) -> Angle {
        Angle(0u32.wrapping_sub(self.0))
    }
}

/// Computes global BAM Angle from view position to target point (x, y).
pub fn point_to_angle(x: f64, y: f64, view_x: f64, view_y: f64) -> Angle {
    let dx = x - view_x;
    let dy = y - view_y;
    if dx == 0.0 && dy == 0.0 {
        return Angle::ZERO;
    }
    let rad = dy.atan2(dx);
    let norm = (rad / (2.0 * PI)).rem_euclid(1.0);
    Angle((norm * 4294967296.0) as u32)
}

/// Carmack's exact R_PointOnSide implementation from linuxdoom-1.10/r_main.c.
/// Returns 0 for front side (child 0), 1 for back side (child 1).
pub fn point_on_side(
    x: f64,
    y: f64,
    node_x: f64,
    node_y: f64,
    node_dx: f64,
    node_dy: f64,
) -> usize {
    if node_dx == 0.0 {
        if x <= node_x {
            return if node_dy > 0.0 { 1 } else { 0 };
        }
        return if node_dy < 0.0 { 1 } else { 0 };
    }
    if node_dy == 0.0 {
        if y <= node_y {
            return if node_dx < 0.0 { 1 } else { 0 };
        }
        return if node_dx > 0.0 { 1 } else { 0 };
    }

    let dx = x - node_x;
    let dy = y - node_y;

    // Cross product: (dy * node_dx) < (node_dy * dx) -> front side (0)
    let left = node_dy * dx;
    let right = dy * node_dx;

    if right < left {
        0 // front side
    } else {
        1 // back side
    }
}

// 5 * 8192 / 4 = 10240 entries
pub static FINESINE: std::sync::LazyLock<Vec<i32>> = std::sync::LazyLock::new(|| {
    let count = 5 * FINEANGLES / 4;
    let mut table = Vec::with_capacity(count);
    for i in 0..count {
        let rad = (i as f64 + 0.5) * (2.0 * PI) / (FINEANGLES as f64);
        let s = rad.sin() * FRACUNIT as f64;
        table.push(s.round() as i32);
    }
    table
});

pub struct CosineLookup;

impl std::ops::Index<usize> for CosineLookup {
    type Output = i32;
    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        &FINESINE[index + FINEANGLES / 4]
    }
}

pub static FINECOSINE: CosineLookup = CosineLookup;

// 4096 entries (-90 deg to +90 deg tangent)
pub static FINETANGENT: std::sync::LazyLock<Vec<i32>> = std::sync::LazyLock::new(|| {
    let count = FINEANGLES / 2; // 4096
    let mut table = Vec::with_capacity(count);
    for i in 0..count {
        let rad = ((i as f64 - 2048.0) + 0.5) * (2.0 * PI) / (FINEANGLES as f64);
        let t = rad.tan() * FRACUNIT as f64;
        table.push(t.clamp(i32::MIN as f64, i32::MAX as f64).round() as i32);
    }
    table
});

/// Projection tables: viewangletox (4096 entries) and xtoviewangle (SCREENWIDTH + 1)
pub struct ProjectionTables {
    pub viewangletox: Vec<i32>,
    pub xtoviewangle: Vec<Angle>,
    pub clipangle: Angle,
}

pub static PROJECTION: std::sync::LazyLock<ProjectionTables> = std::sync::LazyLock::new(|| {
    let center_x = (SCREENWIDTH / 2) as i32;
    let center_x_frac = (center_x << FRACBITS) as f64;

    // Field of view covers 2048 fine angles (90 degrees)
    // 2048 / 4 + 2048 / 2 = 1024 + 2048 = 3072 (45 degrees)
    let tan_45 = FINETANGENT[3072] as f64;
    let focal_length = center_x_frac / tan_45;

    let mut viewangletox = vec![0i32; FINEANGLES / 2];

    for (i, projected_x) in viewangletox.iter_mut().enumerate() {
        let t_val = FINETANGENT[i] as f64;
        let mut x = center_x as f64 - (t_val * focal_length / (FRACUNIT as f64));
        if x < -1.0 {
            x = -1.0;
        } else if x > (SCREENWIDTH as f64 + 1.0) {
            x = SCREENWIDTH as f64 + 1.0;
        }
        *projected_x = x.round() as i32;
    }

    let mut xtoviewangle = vec![Angle::ZERO; SCREENWIDTH + 1];
    for (x, angle) in xtoviewangle.iter_mut().enumerate() {
        let mut i = 0;
        while i < (FINEANGLES / 2) - 1 && viewangletox[i] > x as i32 {
            i += 1;
        }
        let bam = ((i as u32) << ANGLETOFINESHIFT).wrapping_sub(ANG90);
        *angle = Angle(bam);
    }

    // Fencepost cleanup
    for projected_x in &mut viewangletox {
        if *projected_x == -1 {
            *projected_x = 0;
        } else if *projected_x > SCREENWIDTH as i32 {
            *projected_x = SCREENWIDTH as i32;
        }
    }

    let clipangle = xtoviewangle[0];

    ProjectionTables {
        viewangletox,
        xtoviewangle,
        clipangle,
    }
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_point_on_side() {
        // Vertical divider at x=100 going North: (dx=0, dy=100).
        // In DOOM BSP, front side is to the right of the partition line (+X).
        // Point at (150, 50) is to the right (front side 0)
        assert_eq!(point_on_side(150.0, 50.0, 100.0, 0.0, 0.0, 100.0), 0);
        // Point at (50, 50) is to the left (back side 1)
        assert_eq!(point_on_side(50.0, 50.0, 100.0, 0.0, 0.0, 100.0), 1);
    }

    #[test]
    fn test_point_to_angle() {
        let p_east = point_to_angle(10.0, 0.0, 0.0, 0.0);
        let p_north = point_to_angle(0.0, 10.0, 0.0, 0.0);
        let p_west = point_to_angle(-10.0, 0.0, 0.0, 0.0);
        let p_south = point_to_angle(0.0, -10.0, 0.0, 0.0);

        assert_eq!(p_east, Angle::ZERO);
        assert!((p_north.to_degrees() - 90.0).abs() < 0.1);
        assert!((p_west.to_degrees() - 180.0).abs() < 0.1);
        assert!((p_south.to_degrees() - 270.0).abs() < 0.1);
    }

    #[test]
    fn test_projection_tables() {
        let proj = &*PROJECTION;
        assert_eq!(proj.viewangletox.len(), 4096);
        assert_eq!(proj.xtoviewangle.len(), 321);

        // Center column (x=160) should map to angle near zero
        let center_angle = proj.xtoviewangle[160];
        assert!(
            center_angle.to_degrees().abs() < 1.0
                || (center_angle.to_degrees() - 360.0).abs() < 1.0
        );

        // x=0 (left) should have positive angle (~45 degrees)
        let left_deg = proj.xtoviewangle[0].to_degrees();
        assert!((left_deg - 45.0).abs() < 2.0);
    }
}
