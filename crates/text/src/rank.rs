//! How well a vector answers a query: `ts_rank` and `ts_rank_cd`.

use crate::parser::Watch;
use crate::qsort::qsort;
use crate::query::{Item, Operator, Query, Word};
use crate::refused::{PARAMETER, Refused, refused};
use crate::search::{Answer, Hit, Terms, execute};
use crate::vector::{LAST_PLACE, Place, Places, Stored, Vector, Weight};
use std::borrow::Cow;
use std::sync::LazyLock;

/// What the weights D, C, B and A count.
pub const WEIGHTS: [f32; 4] = [0.1, 0.2, 0.4, 1.0];

/// What the bits of a normalization ask for.
mod by {
    pub const LOG_LENGTH: i32 = 1;
    pub const LENGTH: i32 = 2;
    pub const DISTANCE: i32 = 4;
    pub const LEXEMES: i32 = 8;
    pub const LOG_LEXEMES: i32 = 16;
    pub const ITSELF: i32 = 32;
}

/// The weights a caller gives; one below 0 stands for what it is by default.
pub fn weights(given: [f32; 4]) -> Result<[f32; 4], Refused> {
    let mut weights = given;
    for (weight, default) in weights.iter_mut().zip(WEIGHTS) {
        // Not a number is no weight either.
        if weight.is_nan() || *weight < 0.0 {
            *weight = default;
        }
        if *weight > 1.0 {
            return Err(refused(PARAMETER, "weight out of range"));
        }
    }
    Ok(weights)
}

/// How many places a vector has; a lexeme without any counts as one.
fn length(vector: Vector<'_>) -> usize {
    (0..vector.len())
        .map(|n| vector.places(n).len().max(1))
        .sum()
}

/// The words of a query, in order and each once.
fn words(query: Query<'_>) -> Vec<Word<'_>> {
    let mut words: Vec<_> = query.words().collect();
    qsort(&mut words, &|a, b| a.lexeme.cmp(b.lexeme));
    words.dedup_by_key(|word| word.lexeme);
    words
}

/// Places, or the one that a lexeme without any is taken to have.
#[derive(Clone, Copy)]
struct Taken<'a> {
    places: Places<'a>,
    none: Place,
}

impl<'a> Taken<'a> {
    fn new(places: Places<'a>, none: Place) -> Self {
        Self { places, none }
    }

    fn iter(self) -> impl Iterator<Item = Place> + 'a {
        let none = self.places.is_empty().then_some(self.none);
        none.into_iter().chain(self.places.iter())
    }
}

/// By how often the words are there and, if all have to be, how near to each
/// other.
pub fn rank<W: Watch>(
    weights: [f32; 4],
    vector: Vector<'_>,
    query: Query<'_>,
    normal: i32,
    mut watch: W,
) -> Result<f32, W::Stop> {
    if vector.is_empty() || query.is_empty() {
        return Ok(0.0);
    }
    let all = matches!(
        query.item(0),
        Item::Operator {
            operator: Operator::And | Operator::Phrase,
            ..
        }
    );
    let words = words(query);
    let mut rank = if all && words.len() > 1 {
        near(weights, vector, &words, &mut watch)?
    } else {
        often(weights, vector, &words)
    };
    if rank < 0.0 {
        rank = 1e-20;
    }
    let lexemes = vector.len() as f32;
    if normal & by::LOG_LENGTH != 0 {
        rank = (f64::from(rank) / (((length(vector) + 1) as f64).ln() / 2f64.ln())) as f32;
    }
    if normal & by::LENGTH != 0 {
        rank /= length(vector) as f32;
    }
    if normal & by::LEXEMES != 0 {
        rank /= lexemes;
    }
    if normal & by::LOG_LEXEMES != 0 {
        rank = (f64::from(rank) / (((vector.len() + 1) as f64).ln() / 2f64.ln())) as f32;
    }
    if normal & by::ITSELF != 0 {
        rank /= rank + 1.0;
    }
    Ok(rank)
}

/// How much two words so many places apart belong together.
fn closeness(distance: usize) -> f32 {
    static NEAR: LazyLock<[f32; 101]> = LazyLock::new(|| {
        std::array::from_fn(|n| {
            (1.0 / (1.005 + 0.05 * (f64::from(n as f32) / 1.5 - 2.0).exp())) as f32
        })
    });
    NEAR.get(distance).copied().unwrap_or(1e-30)
}

fn near<W: Watch>(
    weights: [f32; 4],
    vector: Vector<'_>,
    words: &[Word<'_>],
    watch: &mut W,
) -> Result<f32, W::Stop> {
    let weight = |place: Place| weights[place.weight() as usize];
    let mut rank = -1.0f32;
    // Of each word before, the places of the last lexeme it stands for.
    let mut before: Vec<Taken<'_>> = vec![];
    for word in words {
        let mut last = None;
        for n in vector.matching(*word) {
            let these = Taken::new(vector.places(n), Place::new(u32::from(LAST_PLACE)));
            last = Some(these);
            for those in &before {
                watch.go_on()?;
                let none = these.places.is_empty() || those.places.is_empty();
                for here in these.iter() {
                    for there in those.iter() {
                        let distance = usize::from(here.at().abs_diff(there.at()));
                        if distance == 0 && !none {
                            continue;
                        }
                        let distance = if distance == 0 { 1 << 14 } else { distance };
                        let both = weight(here) * weight(there) * closeness(distance);
                        let both = f64::from(both).sqrt() as f32;
                        rank = if rank < 0.0 {
                            both
                        } else {
                            (1.0 - (1.0 - f64::from(rank)) * (1.0 - f64::from(both))) as f32
                        };
                    }
                }
            }
        }
        before.extend(last);
    }
    Ok(rank)
}

fn often(weights: [f32; 4], vector: Vector<'_>, words: &[Word<'_>]) -> f32 {
    let mut rank = 0.0f32;
    for word in words {
        for n in vector.matching(*word) {
            let places = Taken::new(vector.places(n), Place::new(0));
            let (mut sum, mut best, mut at) = (0.0f32, -1.0f32, 0);
            for (n, place) in (1..).zip(places.iter()) {
                let weight = weights[place.weight() as usize];
                sum += weight / (n * n) as f32;
                if weight > best {
                    (best, at) = (weight, n);
                }
            }
            let one = best + sum - best / (at * at) as f32;
            // The sum of 1 / n² over all n.
            rank = (f64::from(rank) + f64::from(one) / 1.644_934_066_85) as f32;
        }
    }
    rank / words.len() as f32
}

/// A place where the vector has words of the query.
struct Spot {
    place: Place,
    /// Which words, and which of its places this is for each.
    words: Vec<(usize, usize)>,
}

/// The places of a query's words between two spots.
struct Between<'a> {
    /// All places of the word that is this item.
    all: &'a [Vec<Stored>],
    /// Which of them.
    these: Vec<(usize, usize)>,
}

impl Between<'_> {
    fn clear(&mut self) {
        self.these.fill((0, 0));
    }

    fn add(&mut self, spot: &Spot) {
        for &(word, n) in &spot.words {
            let (start, end) = &mut self.these[word];
            if start == end {
                (*start, *end) = (n, n + 1);
            } else {
                (*start, *end) = ((*start).min(n), (*end).max(n + 1));
            }
        }
    }
}

impl<'a> Terms<'a> for Between<'a> {
    fn has(&self, n: usize, _: Word<'_>) -> Answer {
        let (start, end) = self.these[n];
        if start < end { Answer::Yes } else { Answer::No }
    }

    fn hit(&self, n: usize, word: Word<'_>, hit: &mut Hit<'a>) -> Answer {
        let (start, end) = self.these[n];
        hit.places = Cow::Borrowed(&self.all[n][start..end]);
        self.has(n, word)
    }
}

/// The places of the query's words in the vector, in order, and for each word
/// its own.
fn spots(vector: Vector<'_>, query: Query<'_>) -> (Vec<Spot>, Vec<Vec<Stored>>) {
    let mut found: Vec<(u16, Weight, usize, usize)> = vec![];
    for (item, word) in query.iter().enumerate() {
        let Item::Word(word) = word else { continue };
        for n in vector.matching(word) {
            let places = vector.places(n).iter();
            let taken = places.filter(|place| word.takes(place.weight()));
            found.extend(taken.map(|place| (place.at(), place.weight(), n, item)));
        }
    }
    found.sort_unstable();
    let mut all = vec![vec![]; query.len()];
    let spots = found
        .chunk_by(|a, b| (a.0, a.1, a.2) == (b.0, b.1, b.2))
        .map(|same| {
            let (at, weight, ..) = same[0];
            let words = same.iter().map(|&(.., item)| {
                let own: &mut Vec<Stored> = &mut all[item];
                let at = Place::new(u32::from(at)).stored();
                if own.last() != Some(&at) {
                    own.push(at);
                }
                (item, own.len() - 1)
            });
            Spot {
                words: words.collect(),
                place: Place::new(u32::from(at)).weighing(weight),
            }
        })
        .collect();
    (spots, all)
}

/// By how dense the stretches are that have what the query asks for.
pub fn rank_covers<W: Watch>(
    weights: [f32; 4],
    vector: Vector<'_>,
    query: Query<'_>,
    normal: i32,
    mut watch: W,
) -> Result<f32, W::Stop> {
    let (spots, all) = spots(vector, query);
    if spots.is_empty() {
        return Ok(0.0);
    }
    let parts = weights.map(|weight| 1.0 / f64::from(weight));
    let mut between = Between {
        all: &all,
        these: vec![(0, 0); query.len()],
    };
    let (mut rank, mut sum, mut before, mut covers) = (0.0f64, 0.0f64, 0.0f64, 0);
    let mut from = 0;
    while let Some((start, end)) = cover(&spots, query, &mut between, from, &mut watch)? {
        from = start + 1;
        let place = |n: usize| i32::from(spots[n].place.at());
        let stretch = &spots[start..=end];
        let costs = stretch
            .iter()
            .map(|spot| parts[spot.place.weight() as usize]);
        let density = stretch.len() as f64 / costs.sum::<f64>();
        let words = (end - start) as i32;
        let mut noise = place(end) - place(start) - words;
        if noise < 0 {
            // Past the last place there is, nobody knows.
            noise = words / 2;
        }
        rank += density / f64::from(1 + noise);
        let middle = f64::from(place(end) + place(start)) / 2.0;
        if covers > 0 && middle > before {
            sum += 1.0 / (middle - before);
        }
        before = middle;
        covers += 1;
    }
    let lexemes = vector.len() as f64;
    if normal & by::LOG_LENGTH != 0 {
        rank /= ((length(vector) + 1) as f64).ln();
    }
    if normal & by::LENGTH != 0 {
        rank /= length(vector) as f64;
    }
    if normal & by::DISTANCE != 0 && covers > 0 && sum > 0.0 {
        rank /= f64::from(covers) / sum;
    }
    if normal & by::LEXEMES != 0 {
        rank /= lexemes;
    }
    if normal & by::LOG_LEXEMES != 0 {
        rank /= (lexemes + 1.0).ln() / 2f64.ln();
    }
    if normal & by::ITSELF != 0 {
        rank /= rank + 1.0;
    }
    Ok(rank as f32)
}

/// The first stretch after `from` that has what the query asks for, and
/// nothing shorter at its end does.
fn cover<W: Watch>(
    spots: &[Spot],
    query: Query<'_>,
    between: &mut Between<'_>,
    from: usize,
    watch: &mut W,
) -> Result<Option<(usize, usize)>, W::Stop> {
    let mut fits = |between: &mut Between<'_>, n: usize| {
        between.add(&spots[n]);
        watch.go_on()?;
        Ok(execute(query, between, false) != Answer::No)
    };
    between.clear();
    let mut end = from;
    loop {
        if end == spots.len() {
            return Ok(None);
        }
        if fits(between, end)? {
            break;
        }
        end += 1;
    }
    between.clear();
    let mut start = end;
    while !fits(between, start)? {
        if start == from {
            break;
        }
        start -= 1;
    }
    Ok(Some((start, end)))
}
