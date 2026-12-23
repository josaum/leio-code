//! O-Laya's FCA extent specificity and subsumption projection, specialized
//! to the small file × task-term relation. The independent reference in
//! `tests/olaya_retrieval.rs` propagates weights along the cover arrows.

/// Each bit represents one distinct whole term found in a source prefix.
/// The empty intent contributes no score, including for skipped files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Evidence {
    pub intent: u32,
    pub weight: i64,
}

impl Evidence {
    fn included_in(self, other: Self) -> bool {
        self.intent & other.intent == self.intent
    }

    fn density(self) -> f64 {
        self.weight as f64 / f64::from(self.intent.count_ones().max(1))
    }

    /// The evidence category orders intents by inclusion (the dual of
    /// concept order). Its arrows include identities and all composites.
    /// Take the maximum over the entire down-set in one pass. This is the
    /// least monotone majorant of mean weight per matching term. We keep
    /// each file's own frequency evidence separate from this projection.
    pub fn project(self, rows: &[Self], term_count: usize) -> (i64, usize) {
        if self.intent == 0 || term_count == 0 {
            return (0, 0);
        }
        let mut extent = 0;
        let mut density = self.density();
        for &other in rows {
            // {file}↑↓ contains all files with at least this intent.
            extent += usize::from(self.included_in(other));
            if other.included_in(self) {
                density = density.max(other.density());
            }
        }
        // O-Laya olaya-core/speculative_rust.rs, FCA closure specificity.
        // Coverage grows and extent size falls along every inclusion arrow.
        let factor = if extent <= 1 {
            1.25
        } else {
            (extent as f64).powf(-0.35)
        };
        let specificity = factor * f64::from(self.intent.count_ones()) / term_count as f64;
        // Both signals lie in [0, 80]. Average them so that a term
        // repeated in a different file cannot dominate the lexical score.
        let bonus = ((density + 64.0 * specificity) / 2.0).round() as i64;
        (bonus, extent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_preserves_identity_composition_and_equal_intents() {
        let rows = [
            Evidence::default(),
            Evidence {
                intent: 3,
                weight: 112,
            },
            Evidence {
                intent: 3,
                weight: 32,
            },
            Evidence {
                intent: 7,
                weight: 48,
            },
            Evidence {
                intent: 15,
                weight: 64,
            },
            Evidence {
                intent: 24,
                weight: 160,
            },
        ];
        let projected = rows.map(|r| r.project(&rows, 5));
        assert_eq!(projected[0], (0, 0));
        assert_eq!(projected[1], projected[2]);
        assert_eq!(projected[1].1, 4);
        assert_eq!(projected[3].1, 2);
        // 112/2 is inherited through two inclusions. The incomparable row
        // with density 160/2 cannot influence the result.
        assert_eq!(projected[4], ((56 + 64) / 2, 1));
        for (i, &a) in rows.iter().enumerate() {
            for (j, &b) in rows.iter().enumerate() {
                if a.included_in(b) {
                    assert!(projected[i].0 <= projected[j].0);
                }
            }
        }
    }
}
