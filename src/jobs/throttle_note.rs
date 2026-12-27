// SPDX-License-Identifier: BUSL-1.1

//! The words of a run that a throttled backend stops, the same for every kind.

/// The note of a run that stops on a throttled backend, the same words for
/// every kind: the rejections, the objects after the throttled one on its page
/// (when the kind counts them), and what happens next.
pub(crate) fn throttle_abort_note(rejections: i64, left_on_page: Option<usize>) -> String {
    let rejected = if rejections == 1 {
        "1 SlowDown rejection".to_string()
    } else {
        format!("{rejections} SlowDown rejections")
    };
    let untried = match left_on_page {
        Some(1) => " the run did not try the object after it on this page or on any later page;"
            .to_string(),
        Some(n) if n > 1 => format!(
            " the run did not try the {n} objects after it on this page or on any later page;"
        ),
        _ => String::new(),
    };
    format!(
        "run aborted: backend throttled ({rejected});{untried} \
         the rule tries again at its next run"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_throttle_note_counts_in_correct_plurals_and_says_what_happens_next() {
        assert_eq!(
            throttle_abort_note(1, None),
            "run aborted: backend throttled (1 SlowDown rejection); \
             the rule tries again at its next run"
        );
        let many = throttle_abort_note(3, Some(39));
        assert!(many.contains("(3 SlowDown rejections);"), "{many}");
        assert!(
            many.contains("the 39 objects after it on this page"),
            "{many}"
        );
        assert!(throttle_abort_note(1, Some(1)).contains("the object after it"));
        assert!(!throttle_abort_note(1, Some(0)).contains("did not try"));
        assert!(!throttle_abort_note(5, None).contains("resuming"));
    }
}
