// Adapted from Hex v3.7.0; see LICENSE.hex in src/local_cleanup.
//! Permanent safety shared by v2 ablations and v3. No correction cue lexicon,
//! seam repair, paired-filler guesses or punctuation rescue belongs here.
//! Only vetoes belong here: a word the model would delete stays when its
//! immediate context makes it the clause's own words, never a filler (the
//! quotative "like", and "I mean" right after a subordinator).
use super::decode::Action;
use super::guard::ProtectedTerms;
use super::itn::norm;

/// Structured tokens must not be repunctuated. Plain integers may change
/// trailing clause punctuation, but remain deletion-protected and case-locked.
pub(super) fn surface_locked(word: &str) -> bool {
    word.chars().any(super::atoms::cjk)
        || word.contains(['。', '、', '，', '！', '？', '：', '；'])
        || word.contains(['@', '/', '\\', '_', '`', '-'])
        || word.starts_with("--")
        || word.chars().any(char::is_numeric) && !norm(word).chars().all(|c| c.is_ascii_digit())
        || word
            .chars()
            .zip(word.chars().skip(1))
            .any(|(a, b)| a.is_lowercase() && b.is_uppercase())
        || word.contains('.')
            && word
                .split('.')
                .filter(|p| p.chars().any(char::is_alphanumeric))
                .count()
                > 1
}

pub(super) fn case_locked(word: &str) -> bool {
    surface_locked(word) || word.chars().any(char::is_numeric)
}

fn protected(word: &str, terms: &ProtectedTerms) -> bool {
    let bare = norm(word).replace('’', "'");
    terms.contains(word)
        || case_locked(word)
        || word.chars().any(super::atoms::cjk)
        || word.contains('-')
        || matches!(
            bare.as_str(),
            "no" | "not"
                | "never"
                | "none"
                | "nothing"
                | "nobody"
                | "cannot"
                | "neither"
                | "nor"
                | "without"
        )
        || bare.ends_with("n't")
}

/// I6: only the right-context quotative subset, never "was like super flaky".
fn quotative(words: &[&str], i: usize) -> bool {
    if i == 0 || i + 1 == words.len() || norm(words[i]) != "like" {
        return false;
    }
    let left = norm(words[i - 1]).replace('’', "'");
    let right = norm(words[i + 1]).replace('’', "'");
    matches!(
        left.as_str(),
        "am" | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "i'm"
            | "he's"
            | "she's"
            | "it's"
            | "we're"
            | "they're"
            | "you're"
            | "say"
            | "says"
            | "said"
            | "go"
            | "goes"
            | "went"
    ) && (words[i + 1].starts_with(['"', '“', '‘'])
        || matches!(
            right.as_str(),
            "i" | "we"
                | "you"
                | "he"
                | "she"
                | "they"
                | "it"
                | "let's"
                | "wait"
                | "stop"
                | "hey"
                | "wow"
                | "oh"
                | "what"
                | "why"
                | "how"
        ))
}

/// The start of a filler-tagged "I mean" that is the subject and verb of a
/// subordinate clause ("when I mean best flight", "what I mean is"), never a
/// discourse filler. Any punctuation after the subordinator ("when, I mean,")
/// leaves it a filler.
fn subordinate_i_mean(words: &[&str], actions: &[Action], i: usize) -> bool {
    i > 0
        && i + 1 < words.len()
        && actions[i] == Action::DeleteFiller
        && actions[i + 1] == Action::DeleteFiller
        && norm(words[i]) == "i"
        && norm(words[i + 1]) == "mean"
        && words[i - 1].ends_with(char::is_alphanumeric)
        && matches!(
            norm(words[i - 1]).as_str(),
            "when" | "whenever" | "what" | "whatever" | "if"
        )
}

/// Revert a whole proposed gap if any protected atom would be lost.
/// `paired` is true only for a structurally valid reparandum+cue run, never
/// merely because the independent v2 head named DELETE_CORRECTION.
pub(super) fn enforce(
    words: &[&str],
    actions: &mut [Action],
    paired: &[bool],
    terms: &ProtectedTerms,
) -> usize {
    let mut restored = 0;
    let mut start = 0;
    while start < actions.len() {
        if !actions[start].is_delete() {
            start += 1;
            continue;
        }
        let end = (start..actions.len())
            .find(|&i| !actions[i].is_delete())
            .unwrap_or(actions.len());
        let len = end - start;
        // The deleted run may end in a model-tagged filler bridge, as in
        // "can't we [uh] can't we". Only the repeated prefix is exempt.
        let repeat_end = (start + 1..=end).rev().find(|&split| {
            let n = split - start;
            end + n <= words.len()
                && actions[split..end]
                    .iter()
                    .all(|a| *a == Action::DeleteFiller)
                && actions[end..end + n].iter().all(|a| !a.is_delete())
                && words[start..split]
                    .iter()
                    .zip(&words[end..end + n])
                    .all(|(a, b)| !norm(a).is_empty() && norm(a) == norm(b))
                && !(n == 1 && matches!(norm(words[start]).as_str(), "no" | "not" | "never"))
        });
        let veto = (start..end).any(|i| {
            quotative(words, i) && actions[i] == Action::DeleteFiller
                || !paired[i]
                    && !repeat_end.is_some_and(|end| i < end)
                    && protected(words[i], terms)
        });
        if veto {
            actions[start..end].fill(Action::Keep);
            restored += len;
        } else {
            // Only the two words return; other fillers in the run still go.
            for i in start..end {
                if subordinate_i_mean(words, actions, i) {
                    actions[i..i + 2].fill(Action::Keep);
                    restored += 2;
                }
            }
        }
        start = end;
    }
    if actions.iter().all(|a| a.is_delete()) {
        restored += actions.len();
        actions.fill(Action::Keep);
    }
    restored
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn without_is_protected_from_every_unpaired_deletion() {
        for action in [
            Action::DeleteFiller,
            Action::DeleteRestart,
            Action::DeleteCorrection,
        ] {
            for word in ["without", "Without,"] {
                let words = ["estimates", word, "it,", "with", "it"];
                let mut actions = [Action::Keep, action, action, Action::Keep, Action::Keep];
                enforce(
                    &words,
                    &mut actions,
                    &[false; 5],
                    &ProtectedTerms::default(),
                );
                assert_eq!(actions, [Action::Keep; 5]);
            }
        }
    }
    #[test]
    fn kernel_is_atomic_and_quotative_check_uses_right_context() {
        for (text, keep) in [
            ("she was like we should wait", true),
            ("it was like super flaky", false),
        ] {
            let words: Vec<_> = text.split_whitespace().collect();
            let mut a = vec![Action::Keep; words.len()];
            a[2] = Action::DeleteFiller;
            enforce(
                &words,
                &mut a,
                &vec![false; words.len()],
                &ProtectedTerms::default(),
            );
            assert_eq!(a[2] == Action::Keep, keep);
        }
        let words = ["remove", "not", "this", "please"];
        let mut a = [Action::DeleteRestart; 4];
        a[3] = Action::Keep;
        enforce(&words, &mut a, &[false; 4], &ProtectedTerms::default());
        assert_eq!(a, [Action::Keep; 4]);
    }
    #[test]
    fn explicit_correction_can_replace_digits_but_filler_cannot() {
        let words = ["15,", "sorry,", "50"];
        let mut a = [
            Action::DeleteCorrection,
            Action::DeleteCorrection,
            Action::Keep,
        ];
        enforce(
            &words,
            &mut a,
            &[true, true, false],
            &ProtectedTerms::default(),
        );
        assert!(a[0].is_delete());
        enforce(&words, &mut a, &[false; 3], &ProtectedTerms::default());
        assert_eq!(a, [Action::Keep; 3]);
        for word in [
            "--no-verify",
            "useState",
            "x@y.test",
            "https://x.test",
            "main.rs",
            "a_b",
        ] {
            assert!(surface_locked(word));
        }
    }
    fn enforced(text: &str, tagged: &[(usize, Action)]) -> Vec<bool> {
        let words: Vec<_> = text.split_whitespace().collect();
        let mut actions = vec![Action::Keep; words.len()];
        for &(i, action) in tagged {
            actions[i] = action;
        }
        enforce(
            &words,
            &mut actions,
            &vec![false; words.len()],
            &ProtectedTerms::default(),
        );
        actions.iter().map(|a| a.is_delete()).collect()
    }

    #[test]
    fn i_mean_after_a_subordinator_is_the_clause_not_a_filler() {
        let f = Action::DeleteFiller;
        let deleted = enforced(
            "When I mean best flight, I mean if we can",
            &[(1, f), (2, f), (5, f), (6, f)],
        );
        assert_eq!(
            deleted,
            [
                false, false, false, false, false, true, true, false, false, false
            ]
        );
        // Only "I mean" returns; a filler bridged into the same run still goes.
        let deleted = enforced("what I mean uh is this", &[(1, f), (2, f), (3, f)]);
        assert_eq!(deleted, [false, false, false, true, false, false]);
        // Fillers stay fillers after punctuation, another "mean", or "that".
        for (text, at) in [
            ("I know what you mean, I mean it's hard", 5),
            ("it doesn't mean much, I mean really", 4),
            ("and that I mean was crazy", 2),
            ("when, I mean, we left", 1),
            ("It was, I mean, fine", 2),
        ] {
            let deleted = enforced(text, &[(at, f), (at + 1, f)]);
            assert!(deleted[at] && deleted[at + 1], "{text}");
        }
    }

    #[test]
    fn false_starts_mid_sentence_still_collapse() {
        let r = Action::DeleteRestart;
        for (text, run) in [
            ("so I think, I think we should go", 1..3),
            ("then we went to the, to the store", 3..5),
            ("I was going to, I was going to say", 0..4),
        ] {
            let tagged: Vec<_> = run.clone().map(|i| (i, r)).collect();
            let deleted = enforced(text, &tagged);
            assert!(run.clone().all(|i| deleted[i]), "{text}");
        }
    }

    #[test]
    fn exact_bridged_repeats_exempt_only_the_repeated_prefix() {
        let words = ["can't", "we", "uh", "can't", "we", "ship"];
        let mut actions = [
            Action::DeleteRestart,
            Action::DeleteRestart,
            Action::DeleteFiller,
            Action::Keep,
            Action::Keep,
            Action::Keep,
        ];
        enforce(
            &words,
            &mut actions,
            &[false; 6],
            &ProtectedTerms::default(),
        );
        assert!(actions[0].is_delete());
        let words = ["can't", "we", "15", "can't", "we", "ship"];
        enforce(
            &words,
            &mut actions,
            &[false; 6],
            &ProtectedTerms::default(),
        );
        assert_eq!(actions, [Action::Keep; 6]);
    }
}
