//! Which words of a text are its headline: `mark_hl_words` and
//! `mark_hl_fragments`.

use super::cover::Covers;
use super::{Options, Shown, Word};
use crate::parser::Watch;
use crate::steps::Steps;

/// Marks the words of the headline.
pub(super) fn pick<W: Watch>(
    words: &[Word],
    options: &Options,
    covers: &mut Covers<'_>,
    steps: &mut Steps<W>,
) -> Result<(), W::Stop> {
    let text = Text { words, options };
    if options.fragments != 0 {
        text.fragments(covers, steps)
    } else if options.whole {
        text.show(0, words.len());
        steps.take(words.len())
    } else {
        text.piece(covers, steps)
    }
}

struct Text<'a> {
    words: &'a [Word],
    options: &'a Options,
}

/// How many words a stretch has, and how many of them are the query's.
#[derive(Clone, Copy, Default)]
struct Count {
    all: i32,
    found: i32,
}

impl Count {
    fn add(&mut self, word: &Word) {
        self.all += i32::from(!word.is_gap());
        self.found += i32::from(word.counts());
    }

    fn take(&mut self, word: &Word) {
        self.all -= i32::from(!word.is_gap());
        self.found -= i32::from(word.counts());
    }
}

/// A piece that may become a fragment: from the first to before the last word.
#[derive(Clone, Copy)]
struct Fragment {
    start: usize,
    end: usize,
    count: Count,
    free: bool,
}

impl Text<'_> {
    fn is_bad_end(&self, n: usize) -> bool {
        self.words[n].is_bad_end(self.options.short)
    }

    /// Puts the words from `start` to before `end` into the headline:
    /// `mark_fragment`.
    fn show(&self, start: usize, end: usize) {
        for word in &self.words[start..end] {
            word.shown.set(if word.is_whole() {
                Shown::Skipped
            } else if word.kind == crate::parser::Kind::Tag && !self.options.whole {
                Shown::Space
            } else if word.item != super::NONE {
                Shown::Marked
            } else {
                Shown::Plain
            });
        }
    }

    /// Where the first `least` words end.
    fn beginning(&self) -> usize {
        let mut count = 0;
        let mut end = 0;
        while end < self.words.len() && count < self.options.least {
            count += i32::from(!self.words[end].is_gap());
            end += 1;
        }
        end
    }

    /// The best piece around one cover.
    fn piece<W: Watch>(
        &self,
        covers: &mut Covers<'_>,
        steps: &mut Steps<W>,
    ) -> Result<(), W::Stop> {
        // The best one, whether all of its cover is in it, and how many words
        // of the query.
        let mut best = None;
        while let Some((first, last)) = covers.next(steps)? {
            let (start, end, found) = self.around(first, last, steps)?;
            let whole = start <= first && end > last;
            let good = !self.is_bad_end(end - 1);
            let is_better = best.is_none_or(|(had, most, _, to)| {
                (whole, found) > (had, most)
                    || (whole, found) == (had, most) && good && self.is_bad_end(to - 1)
            });
            if is_better {
                best = Some((whole, found, start, end));
            }
        }
        match best {
            Some((_, _, start, end)) => self.show(start, end),
            None => self.show(0, self.beginning()),
        }
        Ok(())
    }

    /// The piece that shows a cover, from its first to before its last word,
    /// and how many words of the query it has.
    fn around<W: Watch>(
        &self,
        first: usize,
        last: usize,
        steps: &mut Steps<W>,
    ) -> Result<(usize, usize, i32), W::Stop> {
        let (words, options) = (self.words, self.options);
        let (mut start, mut end) = (first, first);
        let mut count = Count::default();
        while end <= last && count.all < options.most {
            count.add(&words[end]);
            end += 1;
        }
        if count.all < options.most {
            // There is room for more, up to a good end.
            end = last;
            while end < words.len() && count.all < options.most {
                if end > last {
                    count.add(&words[end]);
                }
                end += 1;
                if !self.is_bad_end(end - 1) && count.all >= options.least {
                    break;
                }
            }
            if count.all < options.least {
                // The text is at its end, so before it too.
                while start > 0 {
                    start -= 1;
                    count.add(&words[start]);
                    let good = !self.is_bad_end(start) && count.all >= options.least;
                    if good || count.all >= options.most {
                        break;
                    }
                }
            }
        } else {
            // Shorter, if that makes for a good end.
            let mut at = end.min(last);
            while count.all > options.least && self.is_bad_end(at) {
                count.take(&words[at]);
                end = at;
                at -= 1;
            }
        }
        steps.take(end - start)?;
        Ok((start, end, count.found))
    }

    /// Several pieces, those with the most words of the query first.
    fn fragments<W: Watch>(
        &self,
        covers: &mut Covers<'_>,
        steps: &mut Steps<W>,
    ) -> Result<(), W::Stop> {
        let mut all: Vec<Fragment> = vec![];
        while let Some((mut start, last)) = covers.next(steps)? {
            while start <= last {
                let fragment = self.next(start, last);
                steps.take(fragment.end - start)?;
                steps.grow(&mut all, 1)?;
                all.push(fragment);
                start = fragment.end;
            }
        }
        let mut some = false;
        for _ in 0..self.options.fragments {
            steps.take(all.len())?;
            let mut best: Option<Fragment> = None;
            for this in all.iter().filter(|this| this.free) {
                let is_better = best.is_none_or(|best| {
                    this.count.found > best.count.found
                        || this.count.found == best.count.found && this.count.all < best.count.all
                });
                if is_better {
                    best = Some(*this);
                }
            }
            let Some(best) = best else {
                break;
            };
            some = true;
            let (start, end) = self.stretch(best);
            self.show(start, end);
            for other in &mut all {
                other.free &= other.start >= end || other.end <= start;
            }
        }
        if !some {
            self.show(0, self.beginning());
        }
        Ok(())
    }

    /// The next piece of a cover, of as many words as may be, that starts and
    /// ends with words of the query: `get_next_fragment`.
    fn next(&self, start: usize, last: usize) -> Fragment {
        let words = self.words;
        let start = (start..last).find(|n| words[*n].counts()).unwrap_or(last);
        let mut count = Count::default();
        let mut end = start;
        while end <= last && count.all < self.options.most {
            count.add(&words[end]);
            end += 1;
        }
        // Where Postgres stops short of the cover's end: not if only its last
        // word is missing.
        let end = if last > end {
            while !words[end].counts() && end > start {
                count.all -= i32::from(!words[end].is_gap());
                end -= 1;
            }
            end + 1
        } else {
            last + 1
        };
        Fragment {
            start,
            end,
            count,
            free: true,
        }
    }

    /// Makes a fragment longer on both sides, up to good ends.
    fn stretch(&self, of: Fragment) -> (usize, usize) {
        let (words, most) = (self.words, self.options.most);
        let mut count = of.count.all;
        if count >= most {
            return (of.start, of.end);
        }
        let one = |n: usize| i32::from(!words[n].is_gap());
        let is_free = |n: usize| words[n].repeated || words[n].shown.get() == Shown::No;
        let (side, mut more) = ((most - count) / 2, 0);
        let mut start = of.start;
        while start > 0 && more < side && is_free(start - 1) {
            start -= 1;
            more += one(start);
        }
        count += more;
        while start < of.start && self.is_bad_end(start) {
            count -= one(start);
            start += 1;
        }
        let mut end = of.end;
        while end < words.len() && count < most && is_free(end) {
            count += one(end);
            end += 1;
        }
        while end > of.end && self.is_bad_end(end - 1) {
            end -= 1;
        }
        (start, end)
    }
}
