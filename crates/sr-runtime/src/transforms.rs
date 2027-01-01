//! The engine's rotations and rigid transforms, in floating point: a point `p` of an object goes to
//! `rotation(angles) * p + position`.

use std::f64::consts::TAU;

/// Radians per angle unit (2048 per turn).
const ANGLE_UNIT: f64 = TAU / 2048.0;

pub type Mat3 = [[f64; 3]; 3];

/// The rotation of three game angles (in angle units, fractional allowed): local ->
/// parent, `R = Ry(-a1) * Rx(a0) * Rz(a2)` with the standard right-handed axis rotations
/// (Rx(t) = [[1,0,0],[0,c,-s],[0,s,c]], Ry(t) = [[c,0,s],[0,1,0],[-s,0,c]],
/// Rz(t) = [[c,-s,0],[s,c,0],[0,0,1]]).
pub fn rotation(a: [f64; 3]) -> Mat3 {
    let (s0, c0) = (a[0] * ANGLE_UNIT).sin_cos();
    let (s1, c1) = (a[1] * ANGLE_UNIT).sin_cos();
    let (s2, c2) = (a[2] * ANGLE_UNIT).sin_cos();
    [
        [c2 * c1 - s2 * s1 * s0, -c2 * s1 * s0 - s2 * c1, -c0 * s1],
        [s2 * c0, c2 * c0, -s0],
        [s2 * c1 * s0 + c2 * s1, c2 * c1 * s0 - s2 * s1, c1 * c0],
    ]
}

/// A rigid transform `p -> r * p + t`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub r: Mat3,
    pub t: [f64; 3],
}

impl Affine {
    pub const IDENTITY: Affine = Affine { r: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], t: [0.0; 3] };

    pub fn new(r: Mat3, t: [f64; 3]) -> Affine {
        Affine { r, t }
    }

    pub fn apply(&self, p: [f64; 3]) -> [f64; 3] {
        let r = &self.r;
        [
            r[0][0] * p[0] + r[0][1] * p[1] + r[0][2] * p[2] + self.t[0],
            r[1][0] * p[0] + r[1][1] * p[1] + r[1][2] * p[2] + self.t[1],
            r[2][0] * p[0] + r[2][1] * p[1] + r[2][2] * p[2] + self.t[2],
        ]
    }

    /// `self` after `b` (apply b first).
    pub fn after(&self, b: &Affine) -> Affine {
        let mut r = [[0.0; 3]; 3];
        for (i, row) in r.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = (0..3).map(|k| self.r[i][k] * b.r[k][j]).sum();
            }
        }
        let t = self.apply(b.t);
        Affine { r, t }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_axes() {
        // heading (a1) 512 = a quarter turn: local -z (forward) -> world +x
        let r = rotation([0.0, 512.0, 0.0]);
        let fwd = [-r[0][2], -r[1][2], -r[2][2]];
        assert!((fwd[0] - 1.0).abs() < 1e-12 && fwd[1].abs() < 1e-12 && fwd[2].abs() < 1e-12);
        // pitch (a0) > 0 raises the forward direction (y is up)
        let r = rotation([100.0, 0.0, 0.0]);
        assert!(-r[1][2] > 0.0);
        // orthonormal
        let r = rotation([123.0, 1700.0, 345.0]);
        for i in 0..3 {
            for j in 0..3 {
                let d: f64 = (0..3).map(|k| r[k][i] * r[k][j]).sum();
                assert!((d - if i == j { 1.0 } else { 0.0 }).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn one_transform_after_another() {
        let (a, b) = (Affine::new(rotation([10.0, 200.0, 30.0]), [1000.0, -50.0, 7.0]), Affine::new(rotation([400.0, 5.0, 1900.0]), [-30.0, 60.0, 900.0]));
        let p = [3.0, -5.0, 7.0];
        let (both, turn) = (a.after(&b).apply(p), a.apply(b.apply(p)));
        assert!((0..3).all(|i| (both[i] - turn[i]).abs() < 1e-9), "{both:?} {turn:?}");
        assert_eq!(Affine::IDENTITY.apply(p), p);
    }
}
