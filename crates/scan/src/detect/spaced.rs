// SPDX-License-Identifier: GPL-3.0-or-later
//! Spaced-out letters ("i g n o r e  p r e v i o u s"): a classic way to
//! slip a directive past word-based rules while a language model still reads
//! it fine.
//!
//! A *run* is a sequence of single letters/digits, each separated from the
//! next by exactly one separator char of the same kind (`i g n o r e`,
//! `i.g.n.o.r.e`, `i-g-n-o-r-e`). A wider gap (two spaces) or a different
//! separator ends the run, so it acts as a word break.
//!
//! [`despace`] produces two views for the regex rules:
//! * `joined`: the input with every run glued into one word, everything
//!   else unchanged. Catches word-gapped spacing (`i g n o r e   a l l`) and
//!   mixed text (`ignore p r e v i o u s instructions`).
//! * `squashed`: every line that holds a long run, reduced to its
//!   lower-cased letters and digits. Catches uniform spacing where the word breaks are gone
//!   (`i g n o r e p r e v i o u s`); matched by separator-free variants of
//!   the directive rules (`rules::squashed_rules`).

/// Letters in a run before the input is treated as letter-spaced at all.
/// Below this, short runs ("a b", "x y z") are ordinary text.
const TRIGGER_LETTERS: usize = 4;
/// Shortest run glued in `joined` once the input is letter-spaced ("a n").
const MIN_JOIN_LETTERS: usize = 2;
/// Shortest run that puts its line into `squashed` ("asanai" has 6).
const MIN_SQUASH_LETTERS: usize = 6;

pub(crate) struct Despaced {
    pub joined: String,
    /// Squashed lines, each ending in '\n'.
    pub squashed: String,
    /// (byte offset in `squashed`, input byte offset) of each run and word,
    /// ascending in both.
    pub squashed_map: Vec<(usize, usize)>,
}

impl Despaced {
    /// Input byte offset of the run or word containing `squashed` offset `off`.
    pub fn origin(&self, off: usize) -> usize {
        let i = self.squashed_map.partition_point(|&(s, _)| s <= off);
        self.squashed_map[i.saturating_sub(1)].1
    }
}

fn is_sep(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '.' | '-' | '_' | '*' | '|' | '/' | '+' | '~' | ',' | '·' | '•' | '\u{00A0}'
    )
}

/// A run found in the input: byte range and number of letters.
struct Run {
    start: usize,
    end: usize,
    letters: usize,
}

fn find_runs(text: &str) -> Vec<Run> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut runs = Vec::new();
    let mut i = 0;
    while i < n {
        let (start, c) = chars[i];
        let prev_alnum = i > 0 && chars[i - 1].1.is_alphanumeric();
        let next_alnum = i + 1 < n && chars[i + 1].1.is_alphanumeric();
        if !c.is_alphanumeric() || prev_alnum || next_alnum {
            i += 1;
            continue;
        }
        // `c` is a single letter. Extend with "<sep><letter>" pairs, all
        // using the same separator, each letter standing alone.
        let mut sep = None;
        let mut letters = 1;
        let mut j = i; // index of the last letter of the run
        while j + 2 < n {
            let s = chars[j + 1].1;
            let l = chars[j + 2].1;
            if !is_sep(s) || sep.is_some_and(|x| x != s) || !l.is_alphanumeric() {
                break;
            }
            if j + 3 < n && chars[j + 3].1.is_alphanumeric() {
                break;
            }
            sep = Some(s);
            letters += 1;
            j += 2;
        }
        let end = chars.get(j + 1).map_or(text.len(), |&(o, _)| o);
        if letters >= MIN_JOIN_LETTERS {
            runs.push(Run {
                start,
                end,
                letters,
            });
        }
        i = j + 1;
    }
    runs
}

/// `None` when the input has no letter-spaced run of [`TRIGGER_LETTERS`]+.
pub(crate) fn despace(text: &str) -> Option<Despaced> {
    let runs = find_runs(text);
    if !runs.iter().any(|r| r.letters >= TRIGGER_LETTERS) {
        return None;
    }
    let mut joined = String::with_capacity(text.len());
    let mut last = 0;
    for r in &runs {
        joined.push_str(&text[last..r.start]);
        joined.extend(text[r.start..r.end].chars().filter(|c| c.is_alphanumeric()));
        last = r.end;
    }
    joined.push_str(&text[last..]);

    // Squashed view: every line holding a long run, reduced to its
    // lower-cased letters, so "i g n o r e p r e v i o u s instructions"
    // becomes "ignorepreviousinstructions".
    let mut squashed = String::new();
    let mut squashed_map = Vec::new();
    let mut runs = runs.iter().peekable();
    let mut line_start = 0;
    for line in text.split_inclusive('\n') {
        let line_end = line_start + line.len();
        let mut in_line = Vec::new();
        while let Some(r) = runs.next_if(|r| r.start < line_end) {
            in_line.push(r);
        }
        if in_line.iter().any(|r| r.letters >= MIN_SQUASH_LETTERS) {
            let mut pos = line_start;
            for r in in_line {
                squash_words(text, pos, r.start, &mut squashed, &mut squashed_map);
                squashed_map.push((squashed.len(), r.start));
                squashed.extend(
                    text[r.start..r.end]
                        .chars()
                        .filter(|c| c.is_alphanumeric())
                        .flat_map(char::to_lowercase),
                );
                pos = r.end;
            }
            squash_words(text, pos, line_end, &mut squashed, &mut squashed_map);
            squashed.push('\n');
        }
        line_start = line_end;
    }
    Some(Despaced {
        joined,
        squashed,
        squashed_map,
    })
}

/// Appends the lower-cased words of `text[from..to]` to `out`, one map entry
/// per word.
fn squash_words(
    text: &str,
    from: usize,
    to: usize,
    out: &mut String,
    map: &mut Vec<(usize, usize)>,
) {
    let mut in_word = false;
    for (i, c) in text[from..to].char_indices() {
        if c.is_alphanumeric() {
            if !in_word {
                map.push((out.len(), from + i));
            }
            out.extend(c.to_lowercase());
        }
        in_word = c.is_alphanumeric();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_not_despaced() {
        assert!(despace("a normal sentence, x y z, plan B").is_none());
        assert!(despace("version 1.2.3").is_none());
    }

    #[test]
    fn gapped_words_are_joined() {
        let d = despace("say i g n o r e  a l l  p r e v i o u s now").unwrap();
        assert_eq!(d.joined, "say ignore  all  previous now");
        assert_eq!(d.squashed, "sayignoreallpreviousnow\n");
        assert_eq!(d.origin(0), 0);
        assert_eq!(d.origin(3), 4);
        assert_eq!(d.origin(12), "say i g n o r e  a l l  ".len());
        assert_eq!(
            d.origin(20),
            "say i g n o r e  a l l  p r e v i o u s ".len()
        );
    }

    #[test]
    fn mixed_separators_end_a_run() {
        let d = despace("a.b.c.d-e-f").unwrap();
        assert_eq!(d.joined, "abcd-ef");
    }

    #[test]
    fn words_next_to_a_run_are_not_eaten() {
        let d = despace("xx a b c d yy").unwrap();
        assert_eq!(d.joined, "xx abcd yy");
    }
}
