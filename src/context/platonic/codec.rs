//! CPU distillation adapted from the JCube and O-Laya Platonic working papers.
//! The two observations per file let us work in a small Gram matrix. No
//! vocabulary-sized dense matrix, Python process or external model is needed.

use nalgebra::{DMatrix, SymmetricEigen};
use std::collections::BTreeMap;

type Matrix = DMatrix<f64>;
const BIGRAM_BUCKETS: usize = 1 << 15;
const HIDDEN: usize = 32;
const LATENT: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Codec {
    B1,
    B3,
}

// JCube's unigram and hashed-bigram convention. Token zero is reserved.
// Query-only words have IDs >= vocab. They contribute to the norm in
// separate columns and interrupt bigrams, without changing the hash space.
fn counts(tokens: &[usize], vocab: usize, bigrams: bool) -> BTreeMap<usize, usize> {
    let mut counts = BTreeMap::new();
    for &i in tokens {
        let term = if i < vocab { i } else { i + BIGRAM_BUCKETS };
        *counts.entry(term).or_default() += 1;
    }
    if bigrams {
        for w in tokens.windows(2) {
            if w[0] >= vocab || w[1] >= vocab {
                continue;
            }
            let bucket = (w[0].wrapping_mul(1_000_003) ^ w[1].wrapping_mul(2_654_435_761))
                & (BIGRAM_BUCKETS - 1);
            *counts.entry(vocab + bucket).or_default() += 1;
        }
    }
    counts
}

/// Hellinger TF-IDF in sparse columns. The last row is the query.
/// It cannot change document frequencies, IDF or any fitted parameter.
fn gram(rows: &[Vec<usize>], query: &[usize], vocab: usize, bigrams: bool) -> Matrix {
    let n = rows.len();
    let mut columns: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    for (i, seq) in rows.iter().enumerate() {
        for (id, count) in counts(seq, vocab, bigrams) {
            columns.entry(id).or_default().push((i, count));
        }
    }
    let request = counts(query, vocab, bigrams);
    // A previously unseen bigram has zero fitted weight, but contributes
    // to the query norm. This matters for the biased B3 layer.
    for id in request.keys() {
        columns.entry(*id).or_default();
    }
    let mut k = Matrix::zeros(n + 1, n + 1);
    for (id, mut entries) in columns {
        let idf = 1.0 + (((n + 1) as f64) / ((entries.len() + 1) as f64)).ln();
        if let Some(&count) = request.get(&id) {
            entries.push((n, count));
        }
        let weights: Vec<_> = entries
            .into_iter()
            .map(|(i, count)| (i, ((count as f64).ln_1p() * idf).sqrt()))
            .collect();
        for &(i, x) in &weights {
            for &(j, y) in &weights {
                k[(i, j)] += x * y;
            }
        }
    }
    let norms = k.diagonal().map(|x| x.sqrt().max(1e-12));
    for j in 0..=n {
        for i in 0..=n {
            k[(i, j)] /= norms[i] * norms[j];
        }
    }
    k
}

/// Project each view into its similarities to the file centroids. Then
/// solve the whitened cross-view eigensystem (JCube spectral JEPA).
/// Swapping adjacent rows enumerates both ordered pairs for each file.
fn spectral(k: &Matrix) -> Option<(Matrix, Matrix)> {
    let n = k.nrows() - 1;
    // The diagonal identifies a file perfectly even if it shares nothing
    // with any other file. There is no cross-file relation to learn then.
    if !(0..n).any(|i| (0..i / 2 * 2).any(|j| k[(i, j)] > 0.)) {
        return None;
    }
    let mut features = Matrix::from_fn(n, n / 2, |i, j| (k[(i, 2 * j)] + k[(i, 2 * j + 1)]) * 0.5);
    for mut column in features.column_iter_mut() {
        let mean = column.mean();
        column.add_scalar_mut(-mean);
    }
    let covariance = features.transpose() * &features / n as f64;
    let paired = Matrix::from_fn(n, n / 2, |i, j| features[(i ^ 1, j)]);
    let cross = features.transpose() * paired / n as f64;
    let eig = SymmetricEigen::try_new(covariance, 1e-12, 1024)?;
    let floor = (0.01 * eig.eigenvalues.max()).max(1e-8);
    let inv = Matrix::from_diagonal(&eig.eigenvalues.map(|x| 1.0 / x.max(floor).sqrt()));
    let whitening = &eig.eigenvectors * inv * eig.eigenvectors.transpose();
    let aligned = SymmetricEigen::try_new(&whitening * cross * &whitening, 1e-12, 1024)?;
    let mut order: Vec<_> = (0..n / 2)
        .filter(|&i| aligned.eigenvalues[i] > 1e-8)
        .collect();
    order.sort_by(|&i, &j| aligned.eigenvalues[j].total_cmp(&aligned.eigenvalues[i]));
    // Never take just part of a repeated eigenspace. Its individual
    // eigenvectors may rotate arbitrarily between equally valid solves.
    let mut rank = LATENT.min(order.len());
    while rank > 0
        && rank < order.len()
        && aligned.eigenvalues[order[rank - 1]] - aligned.eigenvalues[order[rank]] <= 1e-8
    {
        rank -= 1;
    }
    if rank == 0 {
        return None;
    }
    Some((
        features,
        whitening * aligned.eigenvectors.select_columns(&order[..rank]),
    ))
}

/// The nonlinear layer depends on coordinates. Pivoted Cholesky of Y Y'
/// gives equivalent targets for any orthogonal basis of the chosen space.
/// Break numerical ties by the stable path and view order of the anchors.
fn anchor_frame(targets: &Matrix) -> Option<Matrix> {
    let mut residual = targets * targets.transpose();
    let mut canonical = Matrix::zeros(targets.nrows(), targets.ncols());
    for j in 0..targets.ncols() {
        let peak = residual.diagonal().max();
        if peak < 1e-12 {
            return None;
        }
        let pivot = (0..targets.nrows()).find(|&i| residual[(i, i)] >= peak * (1. - 1e-9))?;
        let axis = residual.column(pivot) / residual[(pivot, pivot)].sqrt();
        residual -= &axis * axis.transpose();
        canonical.set_column(j, &axis);
    }
    Some(canonical)
}

fn teacher(k: &Matrix) -> Option<Matrix> {
    let (features, projection) = spectral(k)?;
    anchor_frame(&(features * projection))
}

/// X' (XX' + 2I)^-1 Y is the static ridge table. Multiply by XX' and
/// x_query X' directly so only the observed rows have to be materialized.
fn linear(k: &Matrix, targets: &Matrix) -> Option<Matrix> {
    let n = targets.nrows();
    let mut system = k.view((0, 0), (n, n)).into_owned();
    for i in 0..n {
        system[(i, i)] += 2.0;
    }
    let coefficients = system.cholesky()?.solve(targets);
    Some(k.columns(0, n) * coefficients)
}

fn gelu(x: f64) -> f64 {
    0.5 * x * (1.0 + (0.797_884_6 * (x + 0.044_715 * x.powi(3))).tanh())
}

fn hidden_parameters(d: usize) -> (Matrix, Vec<f64>) {
    let mut seed = 42_u64;
    let mut uniform = || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 11) as f64 / (1_u64 << 53) as f64
    };
    let scale = (3.0 / d as f64).sqrt();
    let w = Matrix::from_fn(d, HIDDEN, |_, _| scale * (2.0 * uniform() - 1.0));
    (w, (0..HIDDEN).map(|_| uniform() - 0.5).collect())
}

/// B3 combines linear and fixed tanh-GELU features. Fit the output layer
/// with ridge 10 on the anchor rows, excluding the final query row.
fn nonlinear(z: &Matrix, targets: &Matrix) -> Option<Matrix> {
    let d = z.ncols();
    let (w, biases) = hidden_parameters(d);
    let mut h = z * w;
    for (mut column, &bias) in h.column_iter_mut().zip(&biases) {
        column.apply(|x| *x = gelu(*x + bias));
    }
    let mut features = Matrix::zeros(z.nrows(), d + HIDDEN);
    features.columns_mut(0, d).copy_from(z);
    features.columns_mut(d, HIDDEN).copy_from(&h);
    let train = features.rows(0, targets.nrows());
    let mut system = train.transpose() * train;
    for i in 0..d + HIDDEN {
        system[(i, i)] += 10.0;
    }
    let output = system.cholesky()?.solve(&(train.transpose() * targets));
    // Remove the prediction at zero signal *after* fitting the original
    // head. A constant learned bias must not become a directional match
    // when a weak query is normalized for cosine similarity.
    for (i, bias) in biases.into_iter().enumerate() {
        features.column_mut(d + i).add_scalar_mut(-gelu(bias));
    }
    Some(features * output)
}

impl Codec {
    pub(super) fn score(
        self,
        rows: &[Vec<usize>],
        query: &[usize],
        vocab: usize,
    ) -> Option<Vec<f64>> {
        let n = rows.len();
        let unigram = gram(rows, query, vocab, false);
        if unigram.column(n).rows(0, n).amax() < 1e-12 {
            return None;
        }
        let targets = teacher(&unigram)?;
        let encoded = match self {
            Self::B1 => linear(&unigram, &targets)?,
            Self::B3 => {
                let k = gram(rows, query, vocab, true);
                let z = linear(&k, &targets)?;
                if z.row(n).norm() < 1e-10 {
                    return None;
                }
                nonlinear(&z, &targets)?
            }
        };
        let q = encoded.row(n);
        let qnorm = q.norm();
        if qnorm < 1e-10 {
            return None;
        }
        (0..n)
            .step_by(2)
            .map(|i| {
                let file = encoded.row(i) + encoded.row(i + 1);
                let score = file.dot(&q) / (file.norm() * qnorm).max(1e-14);
                score.is_finite().then_some(score)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchors() -> Vec<Vec<usize>> {
        vec![
            vec![1, 2],
            vec![1, 3, 2, 3],
            vec![4, 5],
            vec![4, 6, 5],
            vec![7, 8],
            vec![7, 9],
            vec![10, 11, 1],
            vec![10, 12, 11],
        ]
    }

    #[test]
    fn order_enters_only_through_bigrams_and_unseen_pairs_count_towards_norm() {
        assert_eq!(counts(&[1, 2, 2], 3, false), counts(&[2, 2, 1], 3, false));
        let forward = counts(&[1, 2, 2], 3, true);
        assert_eq!(forward[&2], 2);
        assert_eq!(forward.values().sum::<usize>(), 5);
        assert_ne!(forward, counts(&[2, 2, 1], 3, true));
        let k = gram(&[vec![1, 2]], &[2, 1], 3, true);
        // Two shared words, one observed bigram, one query-only bigram (df = 0).
        let expected = 2. / (3. * (3. + 2_f64.ln())).sqrt();
        assert!((k[(0, 1)] - expected).abs() < 1e-12);
    }

    #[test]
    fn unseen_unigrams_contribute_to_norm_without_bridging_the_gap() {
        let gapped = counts(&[1, 3, 2, 3], 3, true);
        assert_eq!(gapped[&(3 + BIGRAM_BUCKETS)], 2);
        assert_eq!(gapped.len(), 3);
        assert_eq!(gapped, counts(&[1, 3, 2, 3], 3, false));
        let rows = vec![vec![1, 2]];
        let sim = gram(&rows, &[1, 3, 2], 3, true)[(0, 1)];
        assert!(sim > 0. && sim < gram(&rows, &[1, 2], 3, true)[(0, 1)]);
    }

    #[test]
    fn no_arbitrary_subspace_on_disjoint_or_symmetric_files() {
        let disjoint: Vec<_> = (1..=48).map(|i| vec![i]).collect();
        let symmetric: Vec<_> = disjoint.iter().map(|r| vec![49, r[0]]).collect();
        for rows in [&disjoint, &symmetric] {
            for codec in [Codec::B1, Codec::B3] {
                assert!(codec.score(rows, &[1, 2], 50).is_none());
            }
        }
    }

    #[test]
    fn rotated_targets_have_the_same_anchor_frame_and_pairwise_products() {
        let y = Matrix::from_row_slice(4, 2, &[1., 0., 0., 1., -1., 0., 0., -1.]);
        let basis = Matrix::from_row_slice(2, 2, &[0.6, 0.8, 0.8, -0.6]);
        let a = anchor_frame(&y).unwrap();
        let b = anchor_frame(&(&y * basis)).unwrap();
        assert!((&a - &b).amax() < 1e-12);
        assert!((&a * a.transpose() - &y * y.transpose()).amax() < 1e-12);
    }

    #[test]
    fn hidden_layer_cannot_supply_evidence_by_bias_alone() {
        let mut z = Matrix::from_row_slice(5, 2, &[1., 0., 0., 1., -1., 0., 0., -1., 0., 0.]);
        let y = z.rows(0, 4).into_owned();
        assert!(nonlinear(&z, &y).unwrap().row(4).norm() < 1e-14);
        z[(4, 0)] = 1e-6;
        let signal = nonlinear(&z, &y).unwrap().row(4).norm();
        assert!(signal > 0. && signal < 1e-5);
    }

    #[test]
    fn query_cannot_change_anchors_teacher_or_predictions_for_training_rows() {
        let rows = anchors();
        let n = rows.len();
        let train = gram(&rows, &[], 13, false);
        let y = teacher(&train).unwrap();
        for query in [&[1_usize, 3, 3][..], &[7, 11], &[11, 7]] {
            let with_query = gram(&rows, query, 13, false);
            assert_eq!(train.view((0, 0), (n, n)), with_query.view((0, 0), (n, n)));
            assert_eq!(teacher(&with_query).unwrap(), y);
            let predict = |q: &[usize]| {
                let k = gram(&rows, q, 13, true);
                let z = linear(&k, &y).unwrap();
                nonlinear(&z, &y).unwrap().rows(0, n).into_owned()
            };
            assert_eq!(predict(query), predict(&[]));
        }
    }

    #[test]
    fn dual_distillation_matches_explicit_ridge_table() {
        let x = Matrix::from_row_slice(
            5,
            3,
            &[
                1., 0., 0., 0.6, 0.8, 0., 0., 0., 1., 0., 0.8, 0.6, 0., 1., 0.,
            ],
        );
        let y = Matrix::from_row_slice(4, 2, &[1., 0., 2., 1., 0., 1., 1., 2.]);
        let train = x.rows(0, 4);
        let table = (train.transpose() * train + Matrix::identity(3, 3) * 2.)
            .lu()
            .solve(&(train.transpose() * &y))
            .unwrap();
        let predictions = linear(&(&x * x.transpose()), &y).unwrap();
        assert!((&x * table - predictions).amax() < 1e-12);
    }

    #[test]
    fn paired_signal_is_repeatable_and_empty_or_collapsed_evidence_abstains() {
        let rows = anchors();
        for codec in [Codec::B1, Codec::B3] {
            assert!(codec.score(&rows, &[], 13).is_none());
            assert!(codec.score(&rows, &[13], 14).is_none());
            assert!(codec.score(&vec![vec![1, 2]; 6], &[2], 3).is_none());
            let scores = codec.score(&rows, &[4, 6], 13).unwrap();
            assert_eq!(scores, codec.score(&rows, &[4, 6], 13).unwrap());
            assert_eq!(scores.len(), 4);
            assert!(
                scores
                    .iter()
                    .all(|x| x.is_finite() && x.abs() <= 1. + 1e-10)
            );
            assert!(
                scores[1] > 0.5
                    && scores
                        .iter()
                        .enumerate()
                        .all(|(i, &s)| i == 1 || scores[1] > s)
            );
        }
    }
}
