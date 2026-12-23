//! HYP-015 static students. Block operations solve 64 independent ridge
//! regressions without storing a dense vocabulary or example Gram matrix.
use super::{Bag, Vector, WIDTH, learn::pool, loss::Random};
use anyhow::{Context, Result, ensure};
use nalgebra::DMatrix;

const HIDDEN: usize = 2 * WIDTH;
const FEATURES: usize = WIDTH + HIDDEN;

fn adjoint(rows: &[Bag], values: &[Vector], out: &mut [Vector]) {
    out.fill([0.; WIDTH]);
    for (bag, v) in rows.iter().zip(values) {
        for &(id, w) in bag {
            let entry = &mut out[id as usize];
            for j in 0..WIDTH {
                entry[j] += w * v[j];
            }
        }
    }
}

fn product(x: &[Vector], y: &[Vector]) -> [f64; WIDTH] {
    let mut sum = [0.; WIDTH];
    for (a, b) in x.iter().zip(y) {
        for j in 0..WIDTH {
            sum[j] += f64::from(a[j]) * f64::from(b[j]);
        }
    }
    sum
}

/// Return W = Xᵀ (X Xᵀ + 2 I)⁻¹ Y with at most 25 CG steps.
pub(super) fn ridge(rows: &[Bag], target: &[Vector], columns: usize) -> Result<Vec<Vector>> {
    ensure!(
        rows.len() == target.len() && !rows.is_empty(),
        "invalid distillation rows"
    );
    let mut w = vec![[0.; WIDTH]; columns];
    let mut solution = vec![[0.; WIDTH]; rows.len()];
    let mut applied = solution.clone();
    let mut r = target.to_vec();
    let mut p = r.clone();
    let mut rr = product(&r, &r);
    let tolerance = rr.map(|v| (1e-12 * v).max(1e-18));
    for _ in 0..25 {
        if rr.iter().zip(tolerance).all(|(v, t)| *v <= t) {
            break;
        }
        adjoint(rows, &p, &mut w);
        for ((out, row), dir) in applied.iter_mut().zip(rows).zip(&p) {
            *out = pool(row, &w);
            for d in 0..WIDTH {
                out[d] += 2. * dir[d];
            }
        }
        let denom = product(&p, &applied);
        let alpha: Vector = std::array::from_fn(|d| {
            if rr[d] <= tolerance[d] {
                0.
            } else {
                (rr[d] / denom[d]) as f32
            }
        });
        for i in 0..rows.len() {
            for (d, &a) in alpha.iter().enumerate() {
                solution[i][d] += a * p[i][d];
                r[i][d] -= a * applied[i][d];
            }
        }
        let next = product(&r, &r);
        let beta: Vector = std::array::from_fn(|d| (next[d] / rr[d].max(1e-30)) as f32);
        for (v, delta) in p.iter_mut().zip(&r) {
            for d in 0..WIDTH {
                v[d] = if next[d] <= tolerance[d] {
                    0.
                } else {
                    delta[d] + beta[d] * v[d]
                };
            }
        }
        rr = next;
    }
    adjoint(rows, &solution, &mut w);
    ensure!(
        w.iter().flatten().all(|x| x.is_finite()),
        "invalid ridge coefficients"
    );
    Ok(w)
}

/// Fixed Gaussian first layer. The model needs only the seed and output weights.
pub(super) struct Head {
    hidden: Vec<Vector>,
    bias: [f32; HIDDEN],
    pub output: Vec<Vector>,
}

impl Head {
    pub fn new(output: Vec<Vector>) -> Self {
        let mut rng = Random(7);
        let mut row = [0.; WIDTH];
        let hidden = (0..HIDDEN)
            .map(|_| {
                rng.normal(&mut row);
                row.map(|x| (x / (WIDTH as f64).sqrt()) as f32)
            })
            .collect();
        let bias = std::array::from_fn(|_| (rng.unit() - 0.5) as f32);
        Self {
            hidden,
            bias,
            output,
        }
    }

    fn feature(&self, z: &Vector) -> [f32; FEATURES] {
        let mut f = [0.; FEATURES];
        f[..WIDTH].copy_from_slice(z);
        for (i, w) in self.hidden.iter().enumerate() {
            let t = w.iter().zip(z).map(|(a, b)| a * b).sum::<f32>() + self.bias[i];
            f[WIDTH + i] = 0.5 * t * (1. + (0.797_884_6 * (t + 0.044_715 * t.powi(3))).tanh());
        }
        f
    }

    pub fn fit(bags: &[Bag], weights: &[Vector], targets: &[Vector]) -> Result<Self> {
        let mut model = Self::new(Vec::new());
        // Estimate the same centered feature map used by predict.
        let blank = model.feature(&[0.; WIDTH]);
        let mut gram = DMatrix::<f64>::identity(FEATURES, FEATURES) * 50.;
        let mut rhs = DMatrix::<f64>::zeros(FEATURES, WIDTH);
        for (rows, y) in bags.chunks(256).zip(targets.chunks(256)) {
            let mut h = DMatrix::zeros(rows.len(), FEATURES);
            for (i, b) in rows.iter().enumerate() {
                let v = model.feature(&pool(b, weights));
                for j in 0..FEATURES {
                    h[(i, j)] = f64::from(v[j] - blank[j]);
                }
            }
            let target = DMatrix::from_fn(y.len(), WIDTH, |i, j| f64::from(y[i][j]));
            gram += h.transpose() * &h;
            rhs += h.transpose() * target;
        }
        let output = gram
            .cholesky()
            .context("invalid B3 Gram matrix")?
            .solve(&rhs);
        ensure!(output.iter().all(|x| x.is_finite()), "nonfinite B3 output");
        model.output = (0..FEATURES)
            .map(|i| std::array::from_fn(|j| output[(i, j)] as f32))
            .collect();
        Ok(model)
    }

    pub fn predict(&self, z: &Vector) -> Vector {
        let f = self.feature(z);
        // Subtract the prediction at zero to avoid rewarding unknown words.
        let blank = self.feature(&[0.; WIDTH]);
        let mut target = [0.; WIDTH];
        for (i, row) in self.output.iter().enumerate() {
            for d in 0..WIDTH {
                target[d] += (f[i] - blank[i]) * row[d];
            }
        }
        target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_solution_and_streamed_head_match_small_reference() {
        let bags = vec![vec![(0, 1.)], vec![(1, 1.)], vec![(0, 0.5), (1, 0.5)]];
        let y = [[1.; WIDTH], [-1.; WIDTH], [3.; WIDTH]];
        let w = ridge(&bags, &y, 2).unwrap();
        let x = DMatrix::<f64>::from_row_slice(3, 2, &[1., 0., 0., 1., 0.5, 0.5]);
        let target = DMatrix::from_row_slice(3, 1, &[1., -1., 3.]);
        let expected = (x.transpose() * &x + DMatrix::identity(2, 2) * 2.)
            .try_inverse()
            .unwrap()
            * x.transpose()
            * target;
        for i in 0..2 {
            for &x in &w[i] {
                assert!((f64::from(x) - expected[i]).abs() < 1e-6);
            }
        }
        let h = Head::fit(&bags, &w, &y).unwrap();
        assert_eq!(h.predict(&[0.; WIDTH]), [0.; WIDTH]);
        assert_ne!(h.predict(&w[0]), h.predict(&w[1]));
        // Independent small dual solve, using a 3x3 example Gram matrix
        // instead of the feature-space system fitted above.
        let blank = h.feature(&[0.; WIDTH]);
        let rows: Vec<_> = bags.iter().map(|bag| h.feature(&pool(bag, &w))).collect();
        let features =
            DMatrix::<f64>::from_fn(3, FEATURES, |i, j| f64::from(rows[i][j] - blank[j]));
        let kernel = &features * features.transpose();
        let reference = &kernel
            * (kernel.clone() + DMatrix::identity(3, 3) * 50.)
                .try_inverse()
                .unwrap()
            * DMatrix::from_row_slice(3, 1, &[1., -1., 3.]);
        for (i, bag) in bags.iter().enumerate() {
            for x in h.predict(&pool(bag, &w)) {
                assert!((f64::from(x) - reference[i]).abs() < 1e-5);
            }
        }
    }
}
