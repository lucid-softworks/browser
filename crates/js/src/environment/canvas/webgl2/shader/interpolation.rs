//! Interpolate only components actually read by the fragment expression.
//! Keep the provoking vertex separate, even across clipping and winding changes.
use super::Color;

pub(in super::super) const MAX_VARYINGS: usize = 32;
pub(in super::super) type Varyings = [Color; MAX_VARYINGS];

#[derive(Clone, Copy)]
pub(in super::super) struct Interpolants<'a> {
    pub vertices: [&'a Varyings; 3],
    pub provoking: &'a Varyings,
    pub flat: u32,
    pub weights: [f32; 3],
    pub sum: f32,
    pub front_facing: bool,
    pub point_coord: [f32; 2],
    pub depth_range: [f32; 2],
}

impl Default for Interpolants<'_> {
    fn default() -> Self {
        const ZERO: Varyings = [[0.; 4]; MAX_VARYINGS];
        Self {
            vertices: [&ZERO; 3],
            provoking: &ZERO,
            flat: 0,
            weights: [1., 0., 0.],
            sum: 1.,
            front_facing: true,
            point_coord: [0.; 2],
            depth_range: [0., 1.],
        }
    }
}

impl Interpolants<'_> {
    pub(in super::super) fn component(self, index: usize) -> f32 {
        let (slot, k) = (index / 4, index % 4);
        if self.flat & (1 << slot) != 0 {
            return self.provoking[slot][k];
        }
        let [a, b, c] = self.vertices;
        let [x, y, z] = self.weights;
        (a[slot][k] * x + b[slot][k] * y + c[slot][k] * z) / self.sum
    }
}
