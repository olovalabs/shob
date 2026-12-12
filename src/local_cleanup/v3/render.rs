// Adapted from Hex v3.7.0; see LICENSE.hex in src/local_cleanup.
//! Delta edits only, after the final surviving set (including safety vetoes).
use super::super::{atoms::Atoms, decode::Action, itn, safety};
use super::{
    Logits,
    config::{Asr, Decode, PairReadout},
};

fn winner(logits: &[f32], floor: f64) -> usize {
    let peak = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let best = logits.iter().position(|&v| v == peak).unwrap_or(0);
    let total: f64 = logits.iter().map(|&v| f64::from(v - peak).exp()).sum();
    if total.recip() >= floor { best } else { 0 }
}

/// CAP_FIRST/LOWER_FIRST change only Unicode scalar zero, never the tail.
/// ALL_CAPS is explicitly a whole-atom transform; code surfaces lock it too.
fn casing(raw: &str, edit: usize) -> String {
    let mut chars = raw.chars();
    let Some(ch) = chars.next() else {
        return String::new();
    };
    match edit {
        1 => ch.to_uppercase().chain(chars).collect(),
        2 => ch.to_lowercase().chain(chars).collect(),
        3 => raw.to_uppercase(),
        _ => raw.to_owned(),
    }
}

fn punctuation(core: &str, sep: &str, edit: usize, next: Option<&str>) -> (String, String) {
    if edit == 0 || next.is_none() && matches!(edit, 7 | 8) {
        return (core.into(), sep.into());
    }
    let end = core
        .trim_end_matches(['"', '\'', '”', '’', ')', ']', '}'])
        .len();
    let bare = core[..end].trim_end_matches([',', '.', '?', '!', ';', ':', '—', '–']);
    let mark = match edit {
        2 => ",",
        3 => ".",
        4 => "?",
        5 => "!",
        6 => ":",
        _ => "",
    };
    let out = format!("{bare}{mark}{}", &core[end..]);
    let mut gap: String = sep
        .chars()
        .filter(|c| !matches!(c, '—' | '–' | '-'))
        .collect();
    match edit {
        7 => gap = "\n".into(),
        8 => gap = "\n- ".into(),
        _ if gap.is_empty()
            && !sep.is_empty()
            && next.is_some_and(|right| {
                !right.chars().next().is_some_and(super::super::atoms::cjk)
                    && !bare
                        .chars()
                        .next_back()
                        .is_some_and(super::super::atoms::cjk)
            }) =>
        {
            gap.push(' ')
        }
        _ => {}
    }
    (out, gap)
}

pub(super) fn render(
    atoms: &Atoms<'_>,
    logits: &[Logits],
    actions: &[Action],
    spans: &[usize],
    pair: &PairReadout,
    decode: Decode,
    asr: Asr,
) -> String {
    let kept: Vec<usize> = actions
        .iter()
        .enumerate()
        .filter_map(|(i, a)| (!a.is_delete()).then_some(i))
        .collect();
    let mut out = atoms.leading.to_owned();
    let mut m = 0;
    while m < kept.len() {
        let start = kept[m];
        let mut i = start;
        let mut core = atoms.items[i].core.to_owned();
        let mut consumed = 1;
        // Closed grammar ITN consumes only an intact BIO run of surviving atoms.
        if decode.use_itn && spans[i] % 2 == 1 {
            let mut end = i + 1;
            while end < actions.len() && spans[end] == spans[i] + 1 {
                end += 1;
            }
            let kind = [
                itn::Kind::Number,
                itn::Kind::Email,
                itn::Kind::Url,
                itn::Kind::Code,
                itn::Kind::Unit,
            ][(spans[i] - 1) / 2];
            let words: Vec<_> = atoms.items[i..end].iter().map(|a| a.core).collect();
            if actions[i..end].iter().all(|a| !a.is_delete())
                && let Some(formatted) = itn::format_with_punctuation(kind, &words)
            {
                core = formatted;
                consumed = end - i;
                i = end - 1;
            }
        }
        let atom = atoms.items[i];
        let next = kept.get(m + consumed).copied();
        let right = next.unwrap_or(actions.len());
        let seam = right > i + 1;
        let mut features = [0f32; 131];
        features[..64].copy_from_slice(&logits[i].left);
        if let Some(j) = next {
            features[64..128].copy_from_slice(&logits[j].right);
        }
        features[128] = u8::from(seam) as f32;
        features[129] = u8::from(
            atom.core.ends_with(',')
                || atom.trailing_sep.contains(['—', '–'])
                || atom.trailing_sep.contains("--"),
        ) as f32;
        features[130] = u8::from(atoms.items[i + 1..right].iter().any(|a| {
            a.core
                .trim_end_matches(['\"', '\'', '”', '’', ')', ']', '}'])
                .ends_with(['.', '?', '!'])
        })) as f32;
        let mut scores: Vec<f32> = pair
            .weight
            .iter()
            .zip(&pair.bias)
            .map(|(w, b)| b + w.iter().zip(features).map(|(w, x)| w * x).sum::<f32>())
            .collect();
        let raw_punct = atom
            .core
            .trim_end_matches(['"', '\'', '”', '’', ')', ']', '}'])
            .ends_with([',', '.', '?', '!', ';', ':'])
            || atom.trailing_sep.contains(['—', '–'])
            || atom.trailing_sep.contains("--");
        for (edit, score) in scores.iter_mut().enumerate().skip(1) {
            let allowed = if asr.punctuated() {
                (seam || raw_punct) && matches!(edit, 1..=4)
            } else {
                seam || !raw_punct && matches!(edit, 2..=4)
            };
            if !allowed || next.is_none() && matches!(edit, 7 | 8) {
                *score = f32::NEG_INFINITY;
            }
        }
        let locked = safety::surface_locked(&core)
            || atoms.items[start..=i]
                .iter()
                .any(|a| safety::surface_locked(a.core));
        let punct = if locked {
            0
        } else {
            winner(
                &scores,
                if asr.punctuated() && !seam {
                    f64::from(decode.min_nonseam_punct_edit_prob)
                } else {
                    decode.min_punct_edit_prob
                },
            )
        };
        let case = if safety::case_locked(&core)
            || atoms.items[start..=i]
                .iter()
                .any(|a| safety::case_locked(a.core))
        {
            0
        } else {
            winner(&logits[start].case, decode.min_case_edit_prob)
        };
        let core = casing(&core, case);
        let trailing = if next.is_none() && seam {
            atoms.items.last().unwrap().trailing_sep
        } else {
            atom.trailing_sep
        };
        let (core, sep) = punctuation(&core, trailing, punct, next.map(|j| atoms.items[j].core));
        out.push_str(&core);
        out.push_str(&sep);
        m += consumed;
    }
    if decode.use_itn {
        super::super::clock::format_text(&out)
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scalar_zero_edits_preserve_internal_capitals_and_quotes() {
        assert_eq!(casing("useState", 1), "UseState");
        assert_eq!(casing("IPhone", 2), "iPhone");
        assert_eq!(casing("“hello”", 1), "“hello”");
        assert_eq!(punctuation("can,”", " ", 1, Some("ship")).0, "can”");
        assert_eq!(
            punctuation("So", "—", 1, Some("the")),
            ("So".into(), " ".into())
        );
    }
}
