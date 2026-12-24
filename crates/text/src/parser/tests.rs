use super::states::{ITEMS, State};
use super::{Kind, table};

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
