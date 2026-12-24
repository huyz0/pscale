//! How well a vector answers a query: `ts_rank` and `ts_rank_cd`.

use crate::list::List;
use crate::parser::Watch;
use crate::qsort::qsort;
use crate::query::{Item, Operator, Query, Word};
use crate::refused::{PARAMETER, Refused, refused};
use crate::search::{Answer, Hit, Terms, execute};
use crate::steps::Steps;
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
fn words<'a, W: Watch>(query: Query<'a>, steps: &mut Steps<W>) -> Result<List<Word<'a>>, W::Stop> {
    let none = Word {
        lexeme: &[],
        weights: 0,
        prefix: false,
    };
    let mut words = List::new(none, query.words().count(), query.words(), steps)?;
    qsort(words.all(), &|a, b| a.lexeme.cmp(b.lexeme));
    words.dedup(|a, b| a.lexeme == b.lexeme);
    Ok(words)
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
    watch: W,
) -> Result<f32, W::Stop> {
    let steps = &mut Steps::new(watch);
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
    let mut words = words(query, steps)?;
    let words = words.all();
    let mut rank = if all && words.len() > 1 {
        near(weights, vector, words, steps)?
    } else {
        often(weights, vector, words, steps)?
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
    steps: &mut Steps<W>,
) -> Result<f32, W::Stop> {
    let weight = |place: Place| weights[place.weight() as usize];
    let mut rank = -1.0f32;
    // Of each word before, the places of the last lexeme it stands for.
    let none = Taken::new(Places::default(), Place::new(0));
    let mut before = List::new(none, words.len(), std::iter::empty(), steps)?;
    for word in words {
        steps.take(1)?;
        let mut last = None;
        for n in vector.matching(*word) {
            let these = Taken::new(vector.places(n), Place::new(u32::from(LAST_PLACE)));
            last = Some(these);
            steps.take(1)?;
            for those in before.all().iter() {
                steps.take(1 + these.places.len() * those.places.len())?;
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
        if let Some(last) = last {
            before.push(last);
        }
    }
    Ok(rank)
}

fn often<W: Watch>(
    weights: [f32; 4],
    vector: Vector<'_>,
    words: &[Word<'_>],
    steps: &mut Steps<W>,
) -> Result<f32, W::Stop> {
    let mut rank = 0.0f32;
    for word in words {
        steps.take(1)?;
        for n in vector.matching(*word) {
            let places = Taken::new(vector.places(n), Place::new(0));
            steps.take(1 + places.places.len())?;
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
    Ok(rank / words.len() as f32)
}

/// A place where the vector has words of the query.
struct Spot {
    place: Place,
    /// Which of [`Found::words`] are there.
    words: (u32, u32),
}

/// Where the vector has the query's words.
#[derive(Default)]
struct Found {
    /// In order.
    spots: Vec<Spot>,
    /// Which words, and which of its places this is for each.
    words: Vec<(u32, u32)>,
    /// The number of the word that is this item. Those that ask for the same
    /// have the same.
    numbers: Vec<u32>,
    /// All places of each word, one word after the other.
    places: Vec<Stored>,
    /// Where those of a word start.
    starts: Vec<u32>,
}

/// The places of a query's words between two spots.
struct Between<'a> {
    found: &'a Found,
    /// Which of its places, for each word.
    these: Vec<(u32, u32)>,
}

impl Between<'_> {
    fn add(&mut self, spot: &Spot) {
        let (from, to) = spot.words;
        for &(word, n) in &self.found.words[from as usize..to as usize] {
            let (start, end) = &mut self.these[word as usize];
            if start == end {
                (*start, *end) = (n, n + 1);
            } else {
                (*start, *end) = ((*start).min(n), (*end).max(n + 1));
            }
        }
    }
}

impl<'a> Terms<'a> for Between<'a> {
    #[inline]
    fn has<W: Watch>(&self, n: usize, _: Word<'_>, _: &mut Steps<W>) -> Result<Answer, W::Stop> {
        let (start, end) = self.these[self.found.numbers[n] as usize];
        Ok(if start < end { Answer::Yes } else { Answer::No })
    }

    fn hit<W: Watch>(
        &self,
        n: usize,
        word: Word<'_>,
        hit: &mut Hit<'a>,
        steps: &mut Steps<W>,
    ) -> Result<Answer, W::Stop> {
        let number = self.found.numbers[n] as usize;
        let (start, end) = self.these[number];
        let places = &self.found.places[self.found.starts[number] as usize..];
        hit.places = Cow::Borrowed(&places[start as usize..end as usize]);
        self.has(n, word, steps)
    }
}

/// A place of a word.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct One {
    at: u16,
    weight: Weight,
    lexeme: u32,
    word: u32,
}

impl Found {
    fn new<W: Watch>(
        vector: Vector<'_>,
        query: Query<'_>,
        steps: &mut Steps<W>,
    ) -> Result<Self, W::Stop> {
        let mut found = Self::default();
        let words = found.number(query, steps)?;
        let mut all: Vec<One> = vec![];
        steps.grow(&mut found.starts, words.len() + 1)?;
        found.starts.push(0);
        for (number, word) in (0..).zip(&words) {
            steps.take(1)?;
            for n in vector.matching(*word) {
                let places = vector.places(n);
                steps.take(1 + places.len())?;
                steps.grow(&mut all, places.len())?;
                let taken = places.iter().filter(|place| word.takes(place.weight()));
                all.extend(taken.map(|place| One {
                    at: place.at(),
                    weight: place.weight(),
                    lexeme: n as u32,
                    word: number,
                }));
            }
            found.starts.push(all.len() as u32);
        }
        all.sort_unstable();
        steps.grow(&mut found.words, all.len())?;
        steps.grow(&mut found.places, all.len())?;
        found.places.resize(all.len(), [0; 2]);
        // How many places of each word are known.
        let mut known: Vec<u32> = vec![];
        steps.grow(&mut known, words.len())?;
        known.resize(words.len(), 0);
        let same = |a: &One, b: &One| (a.at, a.weight, a.lexeme) == (b.at, b.weight, b.lexeme);
        for spot in all.chunk_by(same) {
            steps.take(spot.len())?;
            steps.grow(&mut found.spots, 1)?;
            let place = Place::new(u32::from(spot[0].at)).stored();
            let from = found.words.len() as u32;
            for one in spot {
                let start = found.starts[one.word as usize];
                let known = &mut known[one.word as usize];
                // Two lexemes of a word may be at one place.
                if *known == 0 || found.places[(start + *known - 1) as usize] != place {
                    found.places[(start + *known) as usize] = place;
                    *known += 1;
                }
                found.words.push((one.word, *known - 1));
            }
            found.spots.push(Spot {
                place: Place::load(place).weighing(spot[0].weight),
                words: (from, found.words.len() as u32),
            });
        }
        Ok(found)
    }

    /// Numbers the words, and gives them by their numbers.
    fn number<'a, W: Watch>(
        &mut self,
        query: Query<'a>,
        steps: &mut Steps<W>,
    ) -> Result<Vec<Word<'a>>, W::Stop> {
        let mut words: Vec<(Word<'a>, u32)> = vec![];
        steps.grow(&mut words, query.words().count())?;
        words.extend((0..).zip(query.iter()).filter_map(|(n, item)| match item {
            Item::Word(word) => Some((word, n)),
            Item::Operator { .. } => None,
        }));
        let key = |word: &Word<'a>| (word.lexeme, word.prefix, word.weights);
        words.sort_unstable_by(|(a, _), (b, _)| key(a).cmp(&key(b)));
        steps.grow(&mut self.numbers, query.len())?;
        self.numbers.resize(query.len(), 0);
        let mut each: Vec<Word<'a>> = vec![];
        steps.grow(&mut each, words.len())?;
        for (word, item) in words {
            if each.last().is_none_or(|last| key(last) != key(&word)) {
                each.push(word);
            }
            self.numbers[item as usize] = each.len() as u32 - 1;
        }
        Ok(each)
    }
}

/// By how dense the stretches are that have what the query asks for.
pub fn rank_covers<W: Watch>(
    weights: [f32; 4],
    vector: Vector<'_>,
    query: Query<'_>,
    normal: i32,
    watch: W,
) -> Result<f32, W::Stop> {
    let steps = &mut Steps::new(watch);
    let found = Found::new(vector, query, steps)?;
    let spots = &found.spots;
    if spots.is_empty() {
        return Ok(0.0);
    }
    let parts = weights.map(|weight| 1.0 / f64::from(weight));
    let mut between = Between {
        found: &found,
        these: vec![],
    };
    steps.grow(&mut between.these, found.starts.len() - 1)?;
    between.these.resize(found.starts.len() - 1, (0, 0));
    let (mut rank, mut sum, mut before, mut covers) = (0.0f64, 0.0f64, 0.0f64, 0);
    let mut from = 0;
    while let Some((start, end)) = cover(query, &mut between, from, steps)? {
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
    query: Query<'_>,
    between: &mut Between<'_>,
    from: usize,
    steps: &mut Steps<W>,
) -> Result<Option<(usize, usize)>, W::Stop> {
    steps.take(between.these.len())?;
    let spots = &between.found.spots;
    let mut fits = |between: &mut Between<'_>, n: usize| {
        between.add(&spots[n]);
        Ok(execute(query, between, false, steps)? != Answer::No)
    };
    between.these.fill((0, 0));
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
    // Only binary values have a place 0, and Postgres stops at it.
    if spots[end].place.at() == 0 {
        return Ok(None);
    }
    between.these.fill((0, 0));
    let mut start = end;
    while !fits(between, start)? {
        if start == from {
            break;
        }
        start -= 1;
    }
    Ok(Some((start, end)))
}
