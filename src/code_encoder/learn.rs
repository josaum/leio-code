//! A shared token encoder and four trainable diagonal message transforms.
//! Each training example is anchored by a single file. No task or history
//! records are inputs. The same loss flows through local and graph views.
use super::loss::{Random, Sketch};
use super::{Bag, Data, RELATIONS, VIEWS, Vector, WIDTH};
use anyhow::{Result, ensure};

pub(super) type Features = [Vector; VIEWS];
type Gates = [Vector; RELATIONS];
const BATCH: usize = 64;
const SLICES: usize = 32;
pub(super) const LAMBDA: f64 = 0.05;
pub(super) const EPOCHS: usize = 24;

pub(super) struct Fit {
    pub embeddings: Vec<Features>,
    pub gates: Gates,
    pub start: [f64; 2],
    pub end: [f64; 2],
}

fn add(y: &mut Vector, x: &Vector, k: f32) {
    for (v, w) in y.iter_mut().zip(x) {
        *v += w * k;
    }
}

pub(super) fn pool(bag: &Bag, weights: &[Vector]) -> Vector {
    let mut out = [0.; WIDTH];
    for &(id, coef) in bag {
        add(&mut out, &weights[id as usize], coef);
    }
    out
}

struct Adam {
    m: Vec<Vector>,
    v: Vec<Vector>,
}
impl Adam {
    fn new(n: usize) -> Self {
        Self {
            m: vec![[0.; WIDTH]; n],
            v: vec![[0.; WIDTH]; n],
        }
    }
    fn update(&mut self, params: &mut [Vector], grad: &[Vector], step: i32, rate: f32) {
        let ma = 1. - 0.9_f32.powi(step);
        let va = 1. - 0.999_f32.powi(step);
        for (((param, m), v), g) in params
            .iter_mut()
            .zip(&mut self.m)
            .zip(&mut self.v)
            .zip(grad)
        {
            for j in 0..WIDTH {
                m[j] = 0.9 * m[j] + 0.1 * g[j];
                v[j] = 0.999 * v[j] + 0.001 * g[j] * g[j];
                param[j] -= rate * (m[j] / ma) / ((v[j] / va).sqrt() + 1e-8);
            }
        }
    }
}

/// Sharing tasks and graph navigation in one space lost task recall.
/// Fit separate instances of the same backbone. Both receive a message in
/// the global views. The link objective also masks half of the last crop
/// and replaces it with a prediction from the adjacent files.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Retrieval,
    Relations,
}
impl Role {
    fn mixing(self, connected: bool) -> (f32, f32, f32) {
        match (self, connected) {
            (_, false) => (0., 0., 1.),
            (Self::Retrieval, true) => (1., 0., 1.),
            (Self::Relations, true) => (0.5, 1.5, 0.5),
        }
    }
}

fn forward(
    role: Role,
    data: &Data,
    bags: &[Bag],
    weights: &[Vector],
    gates: &Gates,
) -> (Vec<Features>, Vec<Vector>) {
    let mut out: Vec<Features> = bags
        .as_chunks::<VIEWS>()
        .0
        .iter()
        .map(|row| std::array::from_fn(|j| pool(&row[j], weights)))
        .collect();
    let mut center = vec![[0.; WIDTH]; out.len()];
    for (h, x) in center.iter_mut().zip(&out) {
        add(h, &x[0], 0.5);
        add(h, &x[1], 0.5);
    }
    for (views, edges) in out.iter_mut().zip(&data.edges) {
        let mut message = [0.; WIDTH];
        for &(neighbor, relation, weight) in edges {
            let w = &gates[relation as usize];
            let x = &center[neighbor as usize];
            for j in 0..WIDTH {
                message[j] += weight * w[j] * x[j];
            }
        }
        let (global, local, keep) = role.mixing(!edges.is_empty());
        add(&mut views[0], &message, global);
        add(&mut views[1], &message, global);
        for (v, m) in views[VIEWS - 1].iter_mut().zip(message) {
            *v = keep * *v + local * m;
        }
    }
    (out, center)
}

fn backward(
    role: Role,
    data: &Data,
    bags: &[Bag],
    center: &[Vector],
    gates: &Gates,
    delta: &[Features],
    tokens: &mut [Vector],
) -> Gates {
    let mut dg = [[0.; WIDTH]; RELATIONS];
    let mut dc = vec![[0.; WIDTH]; center.len()];
    for (d, edges) in delta.iter().zip(&data.edges) {
        let (global, local, _) = role.mixing(!edges.is_empty());
        for &(neighbor, relation, weight) in edges {
            let (i, r) = (neighbor as usize, relation as usize);
            for j in 0..WIDTH {
                let t = weight * (global * (d[0][j] + d[1][j]) + local * d[VIEWS - 1][j]);
                dg[r][j] += t * center[i][j];
                dc[i][j] += t * gates[r][j];
            }
        }
    }
    for (((views, d), dh), edges) in bags
        .as_chunks::<VIEWS>()
        .0
        .iter()
        .zip(delta)
        .zip(dc)
        .zip(&data.edges)
    {
        let (_, _, keep) = role.mixing(!edges.is_empty());
        for (j, bag) in views.iter().enumerate() {
            let mut gradient = d[j];
            if j == VIEWS - 1 {
                gradient = gradient.map(|g| keep * g);
            }
            if j < 2 {
                add(&mut gradient, &dh, 0.5);
            }
            for &(id, coef) in bag {
                add(&mut tokens[id as usize], &gradient, coef);
            }
        }
    }
    dg
}

fn objective(
    x: &[Features],
    order: &[usize],
    rng: &mut Random,
    lambda: f64,
) -> (Vec<Features>, [f64; 2]) {
    let mut grad = vec![[[0.; WIDTH]; VIEWS]; x.len()];
    let chunks = x.len().div_ceil(BATCH);
    let (mut mse, mut ep) = (0., 0.);
    for i in 0..chunks {
        // Balanced batches avoid singleton fragments at the end of an epoch.
        let batch = &order[x.len() * i / chunks..x.len() * (i + 1) / chunks];
        let sketch = Sketch::new(rng.next_seed(), SLICES);
        let (a, b) = sketch.objective(x, batch, &mut grad, lambda);
        let weight = batch.len() as f64 / x.len() as f64;
        mse += weight * a;
        ep += weight * b;
        for &idx in batch {
            for view in &mut grad[idx] {
                for value in view {
                    *value *= weight as f32;
                }
            }
        }
    }
    (grad, [mse, ep])
}

pub(super) fn train(data: &Data, bags: &[Bag], seed: u64, role: Role) -> Result<Fit> {
    let (epochs, lambda) = (EPOCHS, LAMBDA);
    data.validate()?;
    ensure!(
        bags.len() == data.views.len(),
        "invalid training configuration"
    );
    let mut rng = Random(seed);
    let mut gates = [[0.35; WIDTH]; RELATIONS];
    let mut table = vec![[0.; WIDTH]; data.words];
    let mut normal = [0.; WIDTH];
    for t in &mut table {
        rng.normal(&mut normal);
        *t = normal.map(|z| z as f32);
    }
    let mut adam = Adam::new(table.len());
    let mut relation_adam = Adam::new(gates.len());
    let mut grad = vec![[0.; WIDTH]; table.len()];
    let mut start = [0.; 2];
    let mut order = (0..data.edges.len()).collect::<Vec<_>>();
    let fixed = |x: &[Features]| {
        objective(
            x,
            &(0..x.len()).collect::<Vec<_>>(),
            &mut Random(20261222),
            lambda,
        )
        .1
    };
    for epoch in 1..=epochs {
        rng.shuffle(&mut order);
        let (x, center) = forward(role, data, bags, &table, &gates);
        if epoch == 1 {
            start = fixed(&x);
        }
        let (delta, _) = objective(&x, &order, &mut rng, lambda);
        grad.fill([0.; WIDTH]);
        let dg = backward(role, data, bags, &center, &gates, &delta, &mut grad);
        adam.update(&mut table, &grad, epoch as i32, 0.04);
        relation_adam.update(&mut gates, &dg, epoch as i32, 0.015);
    }
    let embeddings = forward(role, data, bags, &table, &gates).0;
    let end = fixed(&embeddings);
    ensure!(
        end.into_iter().all(f64::is_finite)
            && embeddings.iter().flatten().flatten().all(|x| x.is_finite()),
        "nonfinite code embedding"
    );
    Ok(Fit {
        embeddings,
        gates,
        start,
        end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_terms_and_typed_edges_receive_the_adjoint() {
        let data = Data {
            words: 2,
            columns: 2,
            views: vec![],
            edges: vec![vec![(1, 0, 0.5)], vec![(0, 1, 0.75)]],
        };
        let bags = (0..2 * VIEWS)
            .map(|i| vec![((i / VIEWS) as u32, 1.)])
            .collect::<Vec<_>>();
        let mut weights = [[0.; WIDTH]; 2];
        weights[1][3] = 0.8;
        let gates = [[0.35; WIDTH]; RELATIONS];
        for (role, slot) in [
            (Role::Retrieval, 1),
            (Role::Relations, 0),
            (Role::Relations, 4),
        ] {
            let (value, middle) = forward(role, &data, &bags, &weights, &gates);
            let mut dt = [[0.; WIDTH]; 2];
            let mut loss = vec![[[0.; WIDTH]; VIEWS]; 2];
            loss[0][slot][3] = 1.;
            let dg = backward(role, &data, &bags, &middle, &gates, &loss, &mut dt);
            for which in [0, 1] {
                let mut changed = gates;
                let mut table = weights;
                if which == 0 {
                    table[1][3] += 0.01;
                } else {
                    changed[0][3] += 0.01;
                }
                let (y, _) = forward(role, &data, &bags, &table, &changed);
                let difference = (y[0][slot][3] - value[0][slot][3]) / 0.01;
                let actual = if which == 0 { dt[1][3] } else { dg[0][3] };
                assert!((actual - difference).abs() < 2e-5);
            }
            assert!(dg[1].iter().all(|x| *x == 0.));
        }
    }
}
