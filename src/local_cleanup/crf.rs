// Adapted from Hex v3.7.0; see LICENSE.hex in src/local_cleanup.
//! v3 wire order, shared with the trainer. Transitions are [from][to].
//! BOS is a virtual KEEP for the entry penalty. A deletion span is a maximal
//! contiguous non-KEEP run; its gate sums *all* non-KEEP paths in that interval,
//! with unrestricted context (not the product/minimum of token marginals).
use serde::Deserialize;

pub(super) const ACTION_NAMES: [&str; 15] = [
    "KEEP",
    "B_OPENER",
    "I_OPENER",
    "S_FILLER",
    "B_FILLER",
    "I_FILLER",
    "E_FILLER",
    "S_RESTART",
    "B_RESTART",
    "I_RESTART",
    "E_RESTART",
    "B_REPARANDUM",
    "I_REPARANDUM",
    "B_CUE",
    "I_CUE",
];
const NEG: f64 = f64::NEG_INFINITY;

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Crf<const N: usize> {
    pub start: Vec<f64>,
    pub end: Vec<f64>,
    pub trans: Vec<Vec<f64>>,
}

impl<const N: usize> Crf<N> {
    pub fn zeros() -> Self {
        Self {
            start: vec![0.; N],
            end: vec![0.; N],
            trans: vec![vec![0.; N]; N],
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.start.len() != N
            || self.end.len() != N
            || self.trans.len() != N
            || self.trans.iter().any(|r| r.len() != N)
            || self
                .start
                .iter()
                .chain(&self.end)
                .chain(self.trans.iter().flatten())
                .any(|x| !x.is_finite())
        {
            return Err("invalid cleanup CRF dimensions or non-finite weights".into());
        }
        Ok(())
    }

    pub fn viterbi(&self, emissions: &[[f32; N]]) -> Vec<usize> {
        if emissions.is_empty() {
            return Vec::new();
        }
        let mut prev =
            std::array::from_fn::<_, N, _>(|j| self.start[j] + f64::from(emissions[0][j]));
        let mut back = vec![[0usize; N]; emissions.len()];
        for (t, row) in emissions.iter().enumerate().skip(1) {
            prev = std::array::from_fn(|j| {
                let from = argmax((0..N).map(|i| prev[i] + self.trans[i][j]));
                back[t][j] = from;
                prev[from] + self.trans[from][j] + f64::from(row[j])
            });
        }
        let mut path = vec![0; emissions.len()];
        let last = path.len() - 1;
        path[last] = argmax((0..N).map(|i| prev[i] + self.end[i]));
        for t in (1..path.len()).rev() {
            path[t - 1] = back[t][path[t]];
        }
        path
    }

    fn forward(&self, row: &[f32; N], prev: &[f64; N], deleted: bool) -> [f64; N] {
        std::array::from_fn(|j| {
            if deleted && j == 0 {
                NEG
            } else {
                f64::from(row[j]) + lse((0..N).map(|i| prev[i] + self.trans[i][j]))
            }
        })
    }

    pub fn gated(&self, emissions: &[[f32; N]], floor: f64) -> Vec<usize> {
        let mut path = self.viterbi(emissions);
        if path.is_empty() {
            return path;
        }
        let n = path.len();
        let mut alpha = vec![[NEG; N]; n];
        alpha[0] = std::array::from_fn(|j| self.start[j] + f64::from(emissions[0][j]));
        for t in 1..n {
            alpha[t] = self.forward(&emissions[t], &alpha[t - 1], false);
        }
        let mut beta = vec![[NEG; N]; n];
        beta[n - 1].copy_from_slice(&self.end);
        for t in (0..n - 1).rev() {
            beta[t] = std::array::from_fn(|i| {
                lse((0..N)
                    .map(|j| self.trans[i][j] + f64::from(emissions[t + 1][j]) + beta[t + 1][j]))
            });
        }
        let z = lse((0..N).map(|i| alpha[n - 1][i] + self.end[i]));
        if !z.is_finite() {
            return vec![0; n];
        }
        let mut a = 0;
        while a < n {
            if path[a] == 0 {
                a += 1;
                continue;
            }
            let b = (a..n).find(|&t| path[t] == 0).unwrap_or(n);
            let mut restricted = alpha[a];
            restricted[0] = NEG;
            for row in &emissions[a + 1..b] {
                restricted = self.forward(row, &restricted, true);
            }
            let mass = lse((1..N).map(|j| restricted[j] + beta[b - 1][j]));
            if (mass - z).exp() < floor {
                path[a..b].fill(0);
            }
            a = b;
        }
        path
    }
}

fn argmax(values: impl Iterator<Item = f64>) -> usize {
    let mut best = (0, NEG);
    for (i, x) in values.enumerate() {
        if x > best.1 {
            best = (i, x);
        }
    }
    best.0
}

fn lse(values: impl Iterator<Item = f64>) -> f64 {
    values.fold(NEG, |a, b| {
        if a == NEG {
            b
        } else if b == NEG {
            a
        } else {
            a.max(b) + (-(a - b).abs()).exp().ln_1p()
        }
    })
}

fn begins(j: usize) -> bool {
    matches!(j, 0 | 1 | 3 | 4 | 7 | 8 | 11)
}

pub(super) fn action_allowed(i: usize, j: usize) -> bool {
    match i {
        4 | 5 => matches!(j, 5 | 6),
        8 | 9 => matches!(j, 9 | 10),
        11 | 12 => matches!(j, 12 | 13),
        1 | 2 => j == 2 || begins(j),
        13 | 14 => j == 14 || begins(j),
        _ => begins(j),
    }
}

pub(super) fn action_crf(weights: &Crf<15>, keep_bias: f64) -> Crf<15> {
    let mut crf = weights.clone();
    for j in 0..15 {
        crf.start[j] = if begins(j) {
            crf.start[j] - if j != 0 { keep_bias } else { 0. }
        } else {
            NEG
        };
        if matches!(j, 4 | 5 | 8 | 9 | 11 | 12) {
            crf.end[j] = NEG;
        }
        for (i, row) in crf.trans.iter_mut().enumerate() {
            row[j] = if action_allowed(i, j) {
                row[j] - if i == 0 && j != 0 { keep_bias } else { 0. }
            } else {
                NEG
            };
        }
    }
    crf
}

pub(super) fn span_crf() -> Crf<11> {
    let mut crf = Crf::zeros();
    for j in (2..11).step_by(2) {
        crf.start[j] = NEG;
        for (i, row) in crf.trans.iter_mut().enumerate() {
            if i != j && i != j - 1 {
                row[j] = NEG;
            }
        }
    }
    crf
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structural_masks_prevent_half_fillers_restarts_and_cueless_repairs() {
        let crf = action_crf(&Crf::zeros(), 0.);
        for (begin, inside, end) in [(4, 5, 6), (8, 9, 10), (11, 12, 13)] {
            let mut e = vec![[0.; 15]; 3];
            e[0][begin] = 20.;
            e[1][inside] = 20.;
            e[2][0] = 10.;
            let path = crf.viterbi(&e);
            assert_eq!(path, [begin, inside, end]);
            assert_eq!(crf.end[begin], NEG);
            assert_eq!(crf.end[inside], NEG);
        }
        assert_eq!(crf.start[13], NEG);
        for (i, row) in crf.trans.iter().enumerate() {
            assert_eq!(row[13].is_finite(), matches!(i, 11 | 12));
        }
        let span = span_crf();
        assert_eq!(
            span.viterbi(&[[0., 0., 9., 0., 0., 0., 0., 0., 0., 0., 0.]]),
            [0]
        );
        assert_eq!(span.trans[1][4], NEG);
    }

    #[test]
    fn posterior_gate_matches_enumeration_not_token_marginals() {
        let crf = Crf::<2> {
            start: vec![0.; 2],
            end: vec![0.; 2],
            trans: vec![vec![0.; 2]; 2],
        };
        let emissions = [[0., 0.5], [0., 0.5], [5., 0.]];
        // Independent delete posterior per token ~.622, joint for the proposed
        // two-token span ~.387. A .5 threshold must retain BOTH.
        assert_eq!(crf.viterbi(&emissions), [1, 1, 0]);
        assert_eq!(crf.gated(&emissions, 0.5), [0, 0, 0]);
        assert_eq!(crf.gated(&emissions, 0.38), [1, 1, 0]);
    }

    #[test]
    fn viterbi_matches_exhaustive_legal_paths_and_bias_is_once_per_span() {
        let crf = action_crf(&Crf::zeros(), 0.7);
        let e: Vec<[f32; 15]> = (0..3)
            .map(|t| std::array::from_fn(|j| ((t * 17 + j * 7) % 23) as f32 / 7.))
            .collect();
        let score = |p: &[usize]| {
            crf.start[p[0]]
                + crf.end[p[2]]
                + (0..3).map(|t| f64::from(e[t][p[t]])).sum::<f64>()
                + (1..3).map(|t| crf.trans[p[t - 1]][p[t]]).sum::<f64>()
        };
        let mut best = NEG;
        for a in 0..15 {
            for b in 0..15 {
                for c in 0..15 {
                    best = best.max(score(&[a, b, c]));
                }
            }
        }
        assert!((score(&crf.viterbi(&e)) - best).abs() < 1e-9);
        assert_eq!(crf.trans[0][4], -0.7);
        assert_eq!(crf.trans[4][5], 0.);
        assert_eq!(crf.trans[5][6], 0.);
    }
}
