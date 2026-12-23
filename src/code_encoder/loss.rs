//! Differentiable sliced Epps–Pulley loss. Directions and quadrature agree
//! with JCube's Rust SIGReg routine. The gradient also updates the global views.

use super::{VIEWS, Vector, WIDTH};

const KNOTS: usize = 17;
const STEP: f64 = 3.0 / ((KNOTS - 1) as f64);

pub(super) struct Random(pub u64);

impl Random {
    pub fn next_seed(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn unit(&mut self) -> f64 {
        ((self.next_seed() >> 11) as f64 / (1_u64 << 53) as f64).max(1.0e-15)
    }

    pub fn normal(&mut self, output: &mut [f64]) {
        for chunk in output.chunks_mut(2) {
            let radius = (-2. * self.unit().ln()).sqrt();
            let (sin, cos) = (self.unit() * std::f64::consts::TAU).sin_cos();
            chunk[0] = radius * cos;
            if chunk.len() == 2 {
                chunk[1] = radius * sin;
            }
        }
    }

    pub fn shuffle<T>(&mut self, values: &mut [T]) {
        for i in (1..values.len()).rev() {
            values.swap(i, (self.next_seed() % (i + 1) as u64) as usize);
        }
    }
}

type Double = [f64; WIDTH];

/// One set of fresh random unit directions per step, shared by the views.
pub(super) struct Sketch {
    axes: Vec<Double>,
    gaussian: [f64; KNOTS],
}

impl Sketch {
    pub fn new(seed: u64, count: usize) -> Self {
        let mut rng = Random(seed);
        let mut axes = vec![[0.; WIDTH]; count];
        for v in &mut axes {
            rng.normal(v);
            let length = v.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-12);
            for x in v {
                *x /= length;
            }
        }
        Self {
            axes,
            gaussian: std::array::from_fn(|k| (-0.5 * (STEP * k as f64).powi(2)).exp()),
        }
    }

    /// N times the squared characteristic-function gap integrated under
    /// the Gaussian window. Integrate the even function on both halves.
    pub fn sigreg(&self, x: &[Double], grad: &mut [Double]) -> f64 {
        debug_assert_eq!(x.len(), grad.len());
        let n = x.len() as f64;
        let inv = 1. / self.axes.len() as f64;
        let mut loss = 0.;
        let mut angles = vec![[0.; 2]; x.len()];
        let mut current = angles.clone();
        let mut derivative = vec![0.; x.len()];
        for a in &self.axes {
            for ((v, step), cur) in x.iter().zip(&mut angles).zip(&mut current) {
                let y = v.iter().zip(a).map(|(p, r)| p * r).sum::<f64>();
                let (s, c) = (STEP * y).sin_cos();
                *step = [c, s];
                *cur = [1., 0.];
            }
            derivative.fill(0.);
            // The value and derivative at t=0 vanish.
            for k in 1..KNOTS {
                let (mut real, mut imag) = (0., 0.);
                for (z, &[c, s]) in current.iter_mut().zip(&angles) {
                    *z = [z[0] * c - z[1] * s, z[1] * c + z[0] * s];
                    real += z[0];
                    imag += z[1];
                }
                real = real / n - self.gaussian[k];
                imag /= n;
                let weight = self.gaussian[k] * STEP * inv * if k + 1 == KNOTS { 1. } else { 2. };
                loss += n * weight * (real * real + imag * imag);
                let scale = 2. * weight * (k as f64 * STEP);
                for (g, &[c, s]) in derivative.iter_mut().zip(&current) {
                    *g += scale * (c * imag - s * real);
                }
            }
            for (delta, &d) in grad.iter_mut().zip(&derivative) {
                for (g, w) in delta.iter_mut().zip(a) {
                    *g += w * d;
                }
            }
        }
        loss
    }

    /// Eq. 7 of LeJEPA. Views 0 and 1 define a global centroid.
    /// The remaining views predict it. Derivatives flow through both sides.
    pub fn objective(
        &self,
        x: &[[Vector; VIEWS]],
        batch: &[usize],
        grad: &mut [[Vector; VIEWS]],
        lambda: f64,
    ) -> (f64, f64) {
        let n = batch.len();
        let count = (n * WIDTH * VIEWS) as f64;
        let mut agreement = 0.;
        let mut regularizer = 0.;
        let mut input = vec![[0.; WIDTH]; n];
        let mut delta = input.clone();
        for &i in batch {
            for d in 0..WIDTH {
                let mean = (x[i][0][d] as f64 + x[i][1][d] as f64) * 0.5;
                let mut total = 0.;
                for v in 0..VIEWS {
                    let diff = x[i][v][d] as f64 - mean;
                    agreement += diff * diff / count;
                    let g = 2. * (1. - lambda) * diff / count;
                    grad[i][v][d] += g as f32;
                    total += g;
                }
                for global in &mut grad[i][..2] {
                    global[d] -= (0.5 * total) as f32;
                }
            }
        }
        for v in 0..VIEWS {
            for (w, &i) in input.iter_mut().zip(batch) {
                *w = x[i][v].map(f64::from);
            }
            delta.fill([0.; WIDTH]);
            regularizer += self.sigreg(&input, &mut delta) / VIEWS as f64;
            for (row, &i) in delta.iter().zip(batch) {
                for (g, &d) in grad[i][v].iter_mut().zip(row) {
                    *g += (lambda * d / VIEWS as f64) as f32;
                }
            }
        }
        (agreement, regularizer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sigreg_rejects_collapse_and_matches_direct_quadrature() {
        let mut x = vec![[0.; WIDTH]; 96];
        let mut grad = x.clone();
        let sketch = Sketch::new(47, 29);
        let collapse = sketch.sigreg(&x, &mut grad);
        let mut rng = Random(134);
        for z in &mut x {
            rng.normal(z);
        }
        let value = sketch.sigreg(&x, &mut grad);
        assert!(value * 10. < collapse);
        let mut reference = 0.;
        for a in &sketch.axes {
            for k in -16_i32..=16 {
                let t = STEP * f64::from(k);
                let phi = (-0.5 * t * t).exp();
                let (mut re, mut im) = (0., 0.);
                for p in &x {
                    let angle = t * p.iter().zip(a).map(|(x, y)| x * y).sum::<f64>();
                    re += angle.cos() / 96.;
                    im += angle.sin() / 96.;
                }
                reference += ((re - phi).powi(2) + im.powi(2))
                    * phi
                    * STEP
                    * if k.abs() == 16 { 0.5 } else { 1. };
            }
        }
        assert!((reference * 96. / 29. - value).abs() < 1e-10);
    }
    #[test]
    fn both_global_and_local_views_receive_correct_gradients() {
        let sketch = Sketch::new(88, 17);
        let mut rng = Random(1);
        let mut x = vec![[[0.; WIDTH]; VIEWS]; 8];
        for item in &mut x {
            for v in item {
                for t in v {
                    *t = (2. * rng.unit() - 1.) as f32;
                }
            }
        }
        let batch = (0..x.len()).collect::<Vec<_>>();
        let zero = vec![[[0.; WIDTH]; VIEWS]; x.len()];
        let mut grad = zero.clone();
        sketch.objective(&x, &batch, &mut grad, 0.07);
        for (i, v, k) in [(0, 0, 3), (7, 1, 9), (5, 2, 22), (2, 4, 1)] {
            let value = |add: f32| {
                let mut changed = x.clone();
                changed[i][v][k] += add;
                let (a, b) = sketch.objective(&changed, &batch, &mut zero.clone(), 0.07);
                0.93 * a + 0.07 * b
            };
            let numerical = (value(0.002) - value(-0.002)) / 0.004;
            assert!((numerical - f64::from(grad[i][v][k])).abs() < 2e-6);
        }
    }
}
