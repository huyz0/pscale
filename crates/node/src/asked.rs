//! What the nodes ask each other beside sessions: who serves a group, and what the directory of
//! databases says. A question is the first message of a channel, its answer the only one back.

use pscale_catalog::Home;
use pscale_gateway::Wanted;
use pscale_relay::KINDS;
use pscale_txlog::GroupId;
use pscale_wire::PgError;
use pscale_wire::read::Reader;

/// The longest answer: an error's message.
pub(crate) const MAX: usize = 64 << 10;

/// What one node wants to know of another, or done there.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Question {
    /// Whether it serves this group.
    Serves(GroupId),
    /// Where this database is.
    Find(String),
    /// Create this database.
    Create(String, Wanted),
}

/// What it says.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Answer {
    /// It does.
    Yes,
    /// It does not serve the group in question, and has done nothing. Who does, if it knows.
    NotHere(Option<u64>),
    /// Where the database is, none if there is none.
    Found(Option<Home>),
    /// Why it could not. The severity and what surrounds the message stay behind.
    Failed([u8; 5], String),
}

const SERVES: u8 = KINDS;
const FIND: u8 = KINDS + 1;
const CREATE: u8 = KINDS + 2;

fn number(r: &mut Reader<'_>) -> Option<u64> {
    r.bytes(8).ok()?.try_into().ok().map(u64::from_be_bytes)
}

fn rest(r: &mut Reader<'_>) -> Option<String> {
    let all = r.bytes(r.rest().len()).ok()?;
    String::from_utf8(all.to_vec()).ok()
}

impl Question {
    /// The group whose leader can answer.
    pub(crate) fn group(&self) -> GroupId {
        match self {
            Question::Serves(g) => *g,
            Question::Find(_) | Question::Create(..) => pscale_gateway::DIRECTORY,
        }
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        match self {
            Question::Serves(g) => [&[SERVES], &g.to_be_bytes()[..]].concat(),
            Question::Find(name) => [&[FIND], name.as_bytes()].concat(),
            // No group is 0.
            Question::Create(name, w) => {
                let g = w.anchor.unwrap_or(0).to_be_bytes();
                [&[CREATE, u8::from(w.spread)], &g[..], name.as_bytes()].concat()
            }
        }
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        Some(match r.u8().ok()? {
            SERVES => {
                let g = number(&mut r)?;
                r.rest().is_empty().then_some(Question::Serves(g))?
            }
            FIND => Question::Find(rest(&mut r)?),
            CREATE => {
                let spread = match r.u8().ok()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                let anchor = Some(number(&mut r)?).filter(|g| *g != 0);
                Question::Create(rest(&mut r)?, Wanted { anchor, spread })
            }
            _ => return None,
        })
    }
}

impl Answer {
    /// What a failure is to who asked.
    pub(crate) fn failed(e: &PgError) -> Self {
        let mut message = e.message.to_string();
        message.truncate(message.floor_char_boundary(MAX / 2));
        Answer::Failed(e.code, message)
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let bytes = |n: u64| n.to_be_bytes();
        match self {
            Answer::Yes => vec![0],
            // No node is 0.
            Answer::NotHere(n) => [&[1], &bytes(n.unwrap_or(0))[..]].concat(),
            Answer::Found(None) => vec![2],
            Answer::Found(Some(h)) => [&[3], &bytes(h.id)[..], &bytes(h.group)].concat(),
            Answer::Failed(code, message) => [&[4], &code[..], message.as_bytes()].concat(),
        }
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        let answer = match r.u8().ok()? {
            0 => Answer::Yes,
            1 => Answer::NotHere(Some(number(&mut r)?).filter(|n| *n != 0)),
            2 => Answer::Found(None),
            3 => Answer::Found(Some(Home {
                id: number(&mut r)?,
                group: number(&mut r)?,
            })),
            4 => {
                let code = r.bytes(5).ok()?.try_into().ok()?;
                Answer::Failed(code, rest(&mut r)?)
            }
            _ => return None,
        };
        r.rest().is_empty().then_some(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_failure_fits_in_an_answer() {
        // Two bytes to a letter, and one before them: the bound is within one.
        let long = format!("x{}", "é".repeat(MAX));
        let said = Answer::failed(&PgError::error(*b"58000", long.clone()));
        let Answer::Failed(code, cut) = said else {
            panic!("{said:?}");
        };
        assert_eq!((&code, cut.len()), (b"58000", MAX / 2 - 1));
        assert!(long.starts_with(&cut));
    }

    #[test]
    fn questions_and_answers_arrive_as_they_were_said() {
        for q in [
            Question::Serves(7),
            Question::Find("a d".into()),
            Question::Create("d".into(), Wanted::default()),
            Question::Create(
                "d".into(),
                Wanted {
                    anchor: Some(3),
                    spread: true,
                },
            ),
        ] {
            let bytes = q.encode();
            assert!(bytes[0] >= KINDS, "a relay would take it");
            assert_eq!(Question::decode(&bytes), Some(q));
        }
        let home = Home { id: 9, group: 2 };
        for a in [
            Answer::Yes,
            Answer::NotHere(None),
            Answer::NotHere(Some(3)),
            Answer::Found(None),
            Answer::Found(Some(home)),
            Answer::Failed(*b"42P04", "database \"d\" already exists".into()),
        ] {
            assert_eq!(Answer::decode(&a.encode()), Some(a));
        }
        for bad in [
            &[][..],
            &[9],
            &[0, 0],
            &[1, 0],
            &[3; 12],
            &[4, 0],
            &[4, 1, 1, 1, 1, 1, 255],
        ] {
            assert_eq!(Answer::decode(bad), None, "{bad:?}");
        }
        for bad in [
            &[][..],
            &[1],
            &[16; 3],
            &[16; 10],
            &[17, 255],
            &[18; 4],
            &[18; 20],
            &[19],
        ] {
            assert_eq!(Question::decode(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_long_failure_fits_an_answer() {
        let e = PgError::error(*b"XX000", "é".repeat(MAX));
        let bytes = Answer::failed(&e).encode();
        assert!(bytes.len() <= MAX && Answer::decode(&bytes).is_some());
    }
}
