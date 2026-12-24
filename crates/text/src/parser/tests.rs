use super::states::{ITEMS, State};
use super::{FREE, Kind, Parser, Place, Room, TURNS, Watch, table};

#[test]
fn kinds_are_numbered_as_in_postgres() {
    let named: Vec<_> = Kind::all().map(|k| (k as usize, k.alias())).collect();
    assert_eq!(named.len(), 23);
    assert!(named.iter().zip(1..).all(|(k, n)| k.0 == n));
    assert_eq!(named[12], (13, "tag"));
    assert_eq!(Kind::Entity.description(), "XML entity");
}

#[test]
fn the_table_has_each_states_first_item() {
    assert!(table::GO == [table::table(false), table::table(true)]);
    for (state, items) in ITEMS.iter().enumerate() {
        for ignore in [false, true] {
            for b in (0..=u8::MAX).map(Some).chain([None]) {
                let first = |b| {
                    let mut tests = items.iter().map(|i| table::holds(i.test, b, ignore));
                    tests.position(|holds| holds != Some(false)).unwrap()
                };
                let n = first(b);
                assert_eq!(b.map_or(n, |b| first(Some(table::same_as(b)))), n, "{b:?}");
                let from = items
                    .iter()
                    .map(|i| i.then)
                    .chain(ITEMS.iter().flat_map(|i| i.iter().map(|i| i.then)));
                let Some(state) = from.into_iter().find(|s| *s as usize == state) else {
                    continue;
                };
                let go = table::go(ignore, state, b);
                if go.item == table::PLAIN {
                    assert!(
                        go.then == items[n].then
                            || items[n].then == State::Same && go.then == state
                    );
                } else {
                    assert_eq!(usize::from(go.item), n);
                }
            }
        }
    }
}

/// Allows so many bytes and questions, and keeps how many bytes were asked for.
struct Allowed {
    bytes: usize,
    questions: usize,
    held: usize,
}

impl Watch for Allowed {
    type Stop = &'static str;

    fn hold(&mut self, bytes: usize) -> Result<(), &'static str> {
        if self.held + bytes > self.bytes {
            return Err("memory");
        }
        self.held += bytes;
        Ok(())
    }

    fn go_on(&mut self) -> Result<(), &'static str> {
        self.questions = self.questions.checked_sub(1).ok_or("time")?;
        Ok(())
    }
}

#[test]
fn a_token_that_needs_much_is_refused() {
    let read = |text: &str, bytes, questions| {
        let mut allowed = Allowed {
            bytes,
            questions,
            held: 0,
        };
        let mut parser = Parser::with(text, Room::default(), &mut allowed);
        let tokens = parser
            .by_ref()
            .collect::<Result<Vec<_>, _>>()
            .map(|t| t.len());
        assert!(parser.next().is_none());
        assert!(parser.take_room().0.capacity() * size_of::<Place>() <= FREE);
        (tokens, allowed.held)
    };
    // A place for each hyphen, and one for the word.
    assert_eq!(read(&"a-".repeat(120), 0, 9), (Ok(241), 0));
    let text = "a-".repeat(1000);
    let (tokens, held) = read(&text, usize::MAX, 9);
    assert_eq!(tokens, Ok(2001));
    assert!(
        held >= 1000 * size_of::<Place>() && held <= 2 * 2000 * size_of::<Place>(),
        "{held}"
    );
    assert_eq!(read(&text, held, 9), (Ok(2001), held));
    assert_eq!(read(&text, held - 1, 9).0, Err("memory"));

    // One word, a turn for each letter.
    let word = "a".repeat(3 * TURNS as usize - 9);
    assert_eq!(read(&word, 0, 2), (Ok(1), 0));
    assert_eq!(read(&word, 0, 1), (Err("time"), 0));
}

/// Neither the stack nor the turns begin anew in an address within an address.
#[test]
fn addresses_in_addresses_can_be_stopped() {
    let text = "a1@".repeat(100_000);
    let mut allowed = Allowed {
        bytes: usize::MAX,
        questions: 0,
        held: 0,
    };
    let mut tokens = Parser::with(&text, Room::default(), &mut allowed);
    assert!(tokens.any(|token| token.is_err()));
}
