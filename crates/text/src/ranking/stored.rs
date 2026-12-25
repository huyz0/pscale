//! A ranking as bytes, which one part of a statement gives to others. Numbers are little-endian.

use super::{Asked, Counts, Phrase, Ranking, Weighing};
use crate::dictionary::Configuration;

/// Reads numbers and pieces off the front.
struct Front<'a>(&'a [u8]);

impl<'a> Front<'a> {
    fn some(&mut self, n: usize) -> Option<&'a [u8]> {
        let (some, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(some)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.some(N)?.try_into().ok()
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn f32(&mut self) -> Option<f32> {
        self.array().map(f32::from_le_bytes)
    }

    fn i64(&mut self) -> Option<i64> {
        self.array().map(i64::from_le_bytes)
    }

    /// So many things as it says first, each of `least` bytes or more.
    fn list<T>(
        &mut self,
        least: usize,
        mut one: impl FnMut(&mut Self) -> Option<T>,
    ) -> Option<Vec<T>> {
        let n = self.u32()? as usize;
        if n > self.0.len() / least {
            return None;
        }
        (0..n).map(|_| one(self)).collect()
    }
}

impl Ranking {
    /// How many bytes [`Self::write`] appends.
    pub fn stored_len(&self) -> usize {
        let words = self.asked.words().iter().map(|w| 12 + w.len());
        let phrases = self.asked.phrases().iter().map(|p| 8 + 8 * p.words().len());
        36 + words.sum::<usize>() + phrases.sum::<usize>()
    }

    /// Appends its bytes. The configuration goes by its place among all.
    pub fn write(&self, out: &mut Vec<u8>) {
        let all = Configuration::all().position(|c| c == self.configuration);
        let mut u32 = |n: usize| out.extend_from_slice(&(n as u32).to_le_bytes());
        u32(all.unwrap_or(0));
        out.extend_from_slice(&self.by.k1.to_le_bytes());
        out.extend_from_slice(&self.by.b.to_le_bytes());
        out.extend_from_slice(&self.counts.texts.to_le_bytes());
        out.extend_from_slice(&self.counts.lexemes.to_le_bytes());
        let (words, phrases) = (self.asked.words(), self.asked.phrases());
        out.extend_from_slice(&(words.len() as u32).to_le_bytes());
        for (word, with) in words.iter().zip(&self.counts.with) {
            out.extend_from_slice(&with.to_le_bytes());
            out.extend_from_slice(&(word.len() as u32).to_le_bytes());
            out.extend_from_slice(word);
        }
        out.extend_from_slice(&(phrases.len() as u32).to_le_bytes());
        for phrase in phrases {
            out.extend_from_slice(&phrase.times().to_le_bytes());
            out.extend_from_slice(&(phrase.words().len() as u32).to_le_bytes());
            for (word, far) in phrase.words() {
                out.extend_from_slice(&word.to_le_bytes());
                out.extend_from_slice(&far.to_le_bytes());
            }
        }
    }

    /// What [`Ranking::write`] wrote; none if it did not.
    pub fn of_bytes(bytes: &[u8]) -> Option<Self> {
        let mut b = Front(bytes);
        let configuration = Configuration::all().nth(b.u32()? as usize)?;
        let by = Weighing {
            k1: b.f32()?,
            b: b.f32()?,
        };
        let (texts, lexemes) = (b.i64()?, b.i64()?);
        let words = b.list(12, |b| {
            let with = b.i64()?;
            let len = b.u32()? as usize;
            Some((with, Box::<[u8]>::from(b.some(len)?)))
        })?;
        let (with, words): (Vec<i64>, Vec<_>) = words.into_iter().unzip();
        let known = words.len() as u32;
        let phrases = b.list(8, |b| {
            let times = b.u32()?;
            let of = b.list(8, |b| {
                let word = b.u32().filter(|w| *w < known)?;
                Some((word, b.u32()?))
            })?;
            Some(Phrase::new(of, times))
        })?;
        if !b.0.is_empty() || !words.is_sorted() {
            return None;
        }
        let counts = Counts {
            texts,
            lexemes,
            with,
        };
        let asked = Asked::with(words, phrases);
        Some(Self::new(configuration, by, asked, counts))
    }
}
