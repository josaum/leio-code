//! Transductive link recovery. Corpus text, declarations and file identities
//! remain visible. Hide an unordered pair in every direction and relation
//! before computing degrees or limiting fan-out. Each positive source gets
//! equal weight. A tie counts in proportion to remaining top-k places.

use super::{Bag, Data, VIEWS, Vector, centroids, cosine, features, learn, loss::Random, prior};
use crate::model::RepoIndex;
use anyhow::{Result, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const QUERY_LIMIT: usize = 1024;
#[derive(Debug, Serialize)]
pub struct Audit {
    pub seed: u64,
    pub split_seed: u64,
    pub files: usize,
    pub retained_pairs: usize,
    pub withheld_pairs: usize,
    pub evaluated_sources: usize,
    pub available_sources: usize,
    pub metrics: BTreeMap<&'static str, Metrics>,
}

#[derive(Default, Debug, Serialize)]
pub struct Metrics {
    pub hit_at_1: f64,
    pub recall_at_5: f64,
    pub mean_fraction_ahead: f64,
}

impl Metrics {
    fn add(&mut self, mut rows: Vec<(f32, bool)>, positives: usize) {
        rows.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let mut ahead = 0;
        for tied in rows.chunk_by(|a, b| a.0 == b.0) {
            let matches = tied.iter().filter(|x| x.1).count() as f64;
            if ahead == 0 {
                self.hit_at_1 += matches / tied.len() as f64;
            }
            let mass = matches / positives as f64;
            let slots = 5usize.saturating_sub(ahead).min(tied.len());
            self.recall_at_5 += mass * slots as f64 / tied.len() as f64;
            self.mean_fraction_ahead += mass * (ahead as f64 + (tied.len() - 1) as f64 / 2.)
                / rows.len().saturating_sub(1).max(1) as f64;
            ahead += tied.len();
        }
    }
    fn finish(&mut self, n: usize) {
        let n = n as f64;
        self.hit_at_1 /= n;
        self.recall_at_5 /= n;
        self.mean_fraction_ahead /= n;
    }
}

fn neighbors(pairs: &[u32], n: usize) -> Vec<BTreeSet<usize>> {
    let mut v = vec![BTreeSet::new(); n];
    for &pair in pairs {
        let (i, j) = ((pair >> 16) as usize, (pair & 0xffff) as usize);
        v[i].insert(j);
        v[j].insert(i);
    }
    v
}

fn representations(
    data: &Data,
    bags: &[Bag],
    seed: u64,
) -> Result<Vec<(&'static str, Vec<Vector>)>> {
    let fit = |x: &Data, role| centroids(&learn::train(x, bags, seed, role)?);
    let graph = fit(data, learn::Role::Relations)?;
    let retrieval = fit(data, learn::Role::Retrieval)?;
    // The token bags stay fixed. Move the graph as a whole by a single-cycle
    // permutation. This preserves directed types, weights and graph structure.
    let n = data.edges.len();
    let mut order: Vec<_> = (0..n).collect();
    let mut rng = Random(seed ^ 0x5aa5_1af2);
    for i in (1..n).rev() {
        order.swap(i, (rng.next_seed() % i as u64) as usize);
    }
    let mut alt = data.clone();
    for (i, row) in data.edges.iter().enumerate() {
        alt.edges[order[i]] = row
            .iter()
            .map(|&(j, r, w)| (order[j as usize] as u32, r, w))
            .collect();
    }
    let shuffled = fit(&alt, learn::Role::Relations)?;
    alt.edges.iter_mut().for_each(Vec::clear);
    let none = fit(&alt, learn::Role::Relations)?;
    Ok(vec![
        ("related", graph),
        ("retrieval", retrieval),
        ("shuffled", shuffled),
        ("no_edges", none),
    ])
}

/// Run a fresh split in memory. The saved encoder is never opened or replaced.
/// Repeated seeds with the same split use the same held-out pairs.
pub fn audit(index: &RepoIndex, root: &Path, seed: u64, split_seed: u64) -> Result<Audit> {
    super::check_root(index, root)?;
    let features::Corpus {
        data, known, held, ..
    } = features::corpus(index, root, Some(split_seed))?;
    let n = data.edges.len();
    let links = neighbors(&known, n);
    let targets = neighbors(&held, n);
    let mut queries: Vec<_> = (0..n).filter(|&i| !targets[i].is_empty()).collect();
    let available_sources = queries.len();
    if queries.len() > QUERY_LIMIT {
        Random(split_seed ^ 0xd671_2345).shuffle(&mut queries);
        queries.truncate(QUERY_LIMIT);
    }
    let mut result = Audit {
        seed,
        split_seed,
        files: n,
        retained_pairs: known.len(),
        withheld_pairs: held.len(),
        available_sources,
        evaluated_sources: queries.len(),
        metrics: BTreeMap::new(),
    };
    if queries.is_empty() {
        return Ok(result);
    }
    let bags = data.bags(false);
    let representations = representations(&data, &bags, seed)?;
    // A matched, untrained control sees both global views, including
    // path, declarations and shape. Each bag has unit length, so the
    // cosine of their normalized concatenation is their mean dot product.
    let postings = [0, 1].map(|view| {
        let mut table = vec![vec![]; data.words];
        for (i, row) in bags.iter().skip(view).step_by(VIEWS).enumerate() {
            for &(id, w) in row {
                table[id as usize].push((i, w));
            }
        }
        table
    });
    for &i in &queries {
        let y = &targets[i];
        ensure!(
            links[i].is_disjoint(y) && !y.contains(&i),
            "leaking graph split"
        );
        let candidates: Vec<_> = (0..n)
            .filter(|&j| j != i && !links[i].contains(&j))
            .map(|j| (j, y.contains(&j)))
            .collect();
        let [body, structure] = [0, 1].map(|view| {
            let mut similarity = vec![0.; n];
            for &(term, weight) in &bags[i * VIEWS + view] {
                for &(j, w) in &postings[view][term as usize] {
                    similarity[j] += weight * w;
                }
            }
            similarity
        });
        let degree = |j: usize| prior(links[j].len());
        let mut score = |name: &'static str, calc: &dyn Fn(usize) -> f32| {
            let v = candidates
                .iter()
                .map(|&(j, label)| (calc(j), label))
                .collect();
            result.metrics.entry(name).or_default().add(v, y.len());
        };
        score("degree", &degree);
        score("body", &|j| body[j]);
        score("body_degree", &|j| body[j] + degree(j));
        score("views01_degree", &|j| {
            0.5 * (body[j] + structure[j]) + degree(j)
        });
        for (label, space) in &representations {
            if *label == "related" {
                score("cosine", &|j| cosine(&space[i], &space[j]));
            }
            score(label, &|j| cosine(&space[i], &space[j]) + degree(j));
        }
    }
    for metrics in result.metrics.values_mut() {
        metrics.finish(queries.len());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tie_credit_does_not_depend_on_index_order() {
        let mut rows = vec![(0., false); 10];
        rows[9].1 = true;
        rows[0].1 = true;
        let mut m = Metrics::default();
        m.add(rows, 2);
        assert_eq!(m.hit_at_1, 0.2);
        assert_eq!(m.recall_at_5, 0.5);
        assert_eq!(m.mean_fraction_ahead, 0.5);
    }
}
