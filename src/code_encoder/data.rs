use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const WIDTH: usize = 64;
pub const VIEWS: usize = 5;
pub const RELATIONS: usize = 4;
pub const BUCKETS: usize = 65536;
pub const FILE_LIMIT: usize = 16384;
pub const WORD_LIMIT: usize = 131072;
pub type Vector = [f32; WIDTH];
pub type Bag = Vec<(u32, f32)>;
pub type Edge = (u32, u8, f32);

/// Label-free numerical input. Each group of five rows represents a file.
/// Word IDs precede the compacted bigram columns. Each edge has a direction,
/// relation type and degree-normalized weight.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Data {
    pub words: usize,
    pub columns: usize,
    pub views: Vec<Bag>,
    pub edges: Vec<Vec<Edge>>,
}

pub fn normalize(z: &mut [f32]) -> bool {
    let sq = z.iter().map(|v| v * v).sum::<f32>();
    if !sq.is_finite() || sq < 1e-14 {
        return false;
    }
    let scale = 1. / sq.sqrt();
    for x in z {
        *x *= scale;
    }
    true
}

impl Data {
    pub fn validate(&self) -> Result<()> {
        let n = self.edges.len();
        ensure!(
            (2..=FILE_LIMIT).contains(&n) && self.views.len() == VIEWS * n,
            "unexpected training size"
        );
        ensure!(
            (1..=WORD_LIMIT).contains(&self.words)
                && (self.words..=self.words + BUCKETS).contains(&self.columns),
            "invalid vocabulary"
        );
        for row in &self.views {
            ensure!(
                !row.is_empty()
                    && row.len() <= 512
                    && row[0].0 < self.words as u32
                    && row.windows(2).all(|pair| pair[0].0 < pair[1].0)
                    && row
                        .iter()
                        .all(|&(i, w)| (i as usize) < self.columns && w.is_finite() && w > 0.),
                "invalid training features"
            );
        }
        for (i, neighbors) in self.edges.iter().enumerate() {
            ensure!(
                neighbors.len() <= RELATIONS * 32
                    && neighbors.iter().all(|&(j, r, w)| {
                        (j as usize) < n
                            && i != j as usize
                            && (r as usize) < RELATIONS
                            && w.is_finite()
                            && w > 0.
                            && w <= 1.
                    }),
                "invalid graph edge"
            );
        }
        Ok(())
    }

    pub fn bags(&self, bigrams: bool) -> Vec<Bag> {
        self.views
            .iter()
            .map(|v| {
                let mut row = if bigrams {
                    v.clone()
                } else {
                    v.iter()
                        .take_while(|(id, _)| (*id as usize) < self.words)
                        .copied()
                        .collect()
                };
                let inv = 1. / row.iter().map(|(_, x)| x * x).sum::<f32>().sqrt().max(1e-8);
                row.iter_mut().for_each(|(_, x)| *x *= inv);
                row
            })
            .collect()
    }
}

/// Versioned numeric interchange. Validate the entire relation and view
/// structure before making decoded input available to the training loop.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(try_from = "WireTrainingSet")]
pub struct TrainingSet {
    pub format: u32,
    pub data: Data,
}
impl TrainingSet {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.format == 1, "unknown encoder input format");
        self.data.validate()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireTrainingSet {
    format: u32,
    data: Data,
}

impl TryFrom<WireTrainingSet> for TrainingSet {
    type Error = anyhow::Error;
    fn try_from(wire: WireTrainingSet) -> Result<Self> {
        let set = Self {
            format: wire.format,
            data: wire.data,
        };
        set.validate()?;
        Ok(set)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numeric_interchange_is_strict_and_round_trips() {
        let set = TrainingSet {
            format: 1,
            data: Data {
                words: 2,
                columns: 3,
                views: vec![vec![(0, 0.75), (2, 0.25)]; VIEWS * 2],
                edges: vec![vec![(1, 0, 1.)], vec![(0, 1, 1.)]],
            },
        };
        let json = serde_json::to_vec(&set).unwrap();
        assert_eq!(serde_json::from_slice::<TrainingSet>(&json).unwrap(), set);
        for (pointer, bad) in [
            ("/format", json!(2)),
            ("/format", json!("1")),
            ("/data/columns", json!(1)),
            ("/data/views/2", json!([])),
            ("/data/views/1/1/0", json!(0)),
            ("/data/edges/1/0/0", json!(1)),
            ("/data/edges/0/0/1", json!(4)),
            ("/data/edges/0/0/2", json!(-0.05)),
        ] {
            let mut value = json!(set);
            *value.pointer_mut(pointer).unwrap() = bad;
            assert!(
                serde_json::from_value::<TrainingSet>(value).is_err(),
                "{pointer}"
            );
        }
        for pointer in ["", "/data"] {
            let mut value = json!(set);
            value.pointer_mut(pointer).unwrap()["labels"] = json!([]);
            assert!(serde_json::from_value::<TrainingSet>(value).is_err());
        }
    }
}
