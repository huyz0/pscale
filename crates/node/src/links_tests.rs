//! How a node finds who serves a group, and to whom it speaks.

use std::collections::VecDeque;

use pscale_gateway::{DIRECTORY, Elsewhere, Wanted};
use pscale_wire::code;

use super::*;
use crate::asked::{Answer, Question};
use crate::guide::Directory;
use crate::pipes::common::{self, Pipes, ms, run};

/// The group in question, which has the directory; nodes 2, 3 and 4 have its voters, and node 5 has none.
const GROUP: GroupId = DIRECTORY;

#[derive(Default)]
struct Told {
    /// What each says when asked who serves the group. One that has nothing to say stays silent.
    says: BTreeMap<u64, Answer>,
    /// Who was asked, in order.
    asked: Vec<u64>,
    /// What came for the stores, and where.
    messages: VecDeque<(u64, Bytes)>,
    /// Which fragments all of them run; none if they do not know the question.
    runs: Option<u32>,
}

struct Other(u64, Arc<Mutex<Told>>);

impl Handler for Other {
    fn message(&self, _: u64, m: Bytes) {
        self.1.lock().unwrap().messages.push_back((self.0, m));
    }

    fn channel(&self, _: u64, c: Channel) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let (node, told) = (self.0, Arc::clone(&self.1));
        Box::pin(async move {
            let q = c.recv(MAX_FIRST).await.unwrap().unwrap();
            if q[..] == [FRAGMENTS] {
                let runs = {
                    let mut told = told.lock().unwrap();
                    told.asked.push(node);
                    told.runs
                };
                if let Some(version) = runs {
                    tell_fragments(version, c).await;
                }
                return;
            }
            let said = if Question::decode(&q) != Some(Question::Serves(GROUP)) {
                None
            } else {
                let mut told = told.lock().unwrap();
                told.asked.push(node);
                told.says.get(&node).map(Answer::encode)
            };
            match said {
                Some(a) => c.send(&a).await.unwrap(),
                None => ms(1_000_000).await,
            }
            c.finish();
        })
    }
}

/// Node 1 among the others.
struct Net {
    links: Arc<Links>,
    guide: Arc<Guide>,
    own: Receiver<Bytes>,
    told: Arc<Mutex<Told>>,
    _all: Vec<Arc<Network>>,
}

async fn net() -> Net {
    let (pipes, told) = (Pipes::default(), Arc::<Mutex<Told>>::default());
    let start = |node| {
        let others: Vec<u64> = (1..=5).filter(|n| *n != node).collect();
        let to = Arc::new(Other(node, Arc::clone(&told)));
        common::start(node, &pipes, &others, Settings::default(), to)
    };
    let all: Vec<_> = (1..=5).map(start).collect();
    let (links, own) = Links::new(1, vec![2, 3, 4, 5]);
    let groups = BTreeMap::from([(GROUP, vec![2, 3, 4])]);
    let guide = Guide::new(Arc::clone(&links), &groups, &BTreeMap::new());
    let _ = links.network.set(Arc::downgrade(&all[0]));
    let _ = links.guide.set(Arc::downgrade(&guide));
    ms(1_000).await;
    assert!((2..=5).all(|n| all[0].is_connected(n)));
    Net {
        links,
        guide,
        own,
        told,
        _all: all,
    }
}

impl Net {
    /// What they say from now on.
    async fn say(&self, says: impl IntoIterator<Item = (u64, Answer)>) {
        self.told.lock().unwrap().says = says.into_iter().collect();
        // Nothing is believed for longer than this without a question.
        ms(30).await;
    }

    async fn serving(&self) -> (Option<u64>, Vec<u64>) {
        let found = self.guide.serving(GROUP).await;
        (found, std::mem::take(&mut self.told.lock().unwrap().asked))
    }

    async fn heard(&self) -> Vec<(u64, Bytes)> {
        ms(100).await;
        self.told.lock().unwrap().messages.drain(..).collect()
    }
}

const NOBODY: Answer = Answer::NotHere(None);

#[test]
fn who_serves_a_group_says_so_itself() {
    run(async {
        let n = net().await;
        // Another voter knows who: that one is asked next, and must say so.
        n.say([(2, Answer::NotHere(Some(4))), (3, NOBODY), (4, Answer::Yes)])
            .await;
        assert_eq!(n.serving().await, (Some(4), vec![2, 4]));
        // An answer does for all who ask at once.
        assert_eq!(n.serving().await, (Some(4), vec![]));
        // The last one is asked first.
        n.say([(4, Answer::Yes)]).await;
        assert_eq!(n.serving().await, (Some(4), vec![4]));
        n.say([(2, NOBODY), (3, Answer::Yes), (4, NOBODY)]).await;
        assert_eq!(n.serving().await, (Some(3), vec![4, 2, 3]));
        // A node without a voter is not believed, nor asked.
        n.say([
            (2, Answer::NotHere(Some(5))),
            (3, Answer::NotHere(Some(2))),
            (4, NOBODY),
            (5, Answer::Yes),
        ])
        .await;
        assert_eq!(n.serving().await, (None, vec![3, 2, 4]));
        assert_eq!(n.guide.known(GROUP), None);
    });
}

/// One that is only slow keeps its sessions, unless another says that it serves the group.
#[test]
fn a_silent_node_is_left_only_for_another() {
    run(async {
        let n = net().await;
        n.say([(2, Answer::Yes)]).await;
        assert_eq!(n.serving().await.0, Some(2));
        n.say([(3, NOBODY), (4, NOBODY)]).await;
        assert_eq!(n.serving().await, (Some(2), vec![2, 3, 4]));
        n.say([(4, Answer::Yes)]).await;
        assert_eq!(n.serving().await, (Some(4), vec![2, 3, 4]));
        // Silence of one that did not serve it says nothing.
        n.say([(3, NOBODY), (4, NOBODY)]).await;
        assert_eq!(n.serving().await, (None, vec![4, 2, 3]));
    });
}

/// Who serves a group that was asked for once is looked for again and again; the others are not.
#[test]
fn a_change_is_noticed_without_a_question() {
    run(async {
        let n = net().await;
        let keeps_up = async |ms| {
            let keeps = Arc::clone(&n.guide).keep_up(GROUP);
            let _ = tokio::time::timeout(Duration::from_millis(ms), keeps).await;
        };
        n.say([(2, Answer::Yes)]).await;
        keeps_up(5_000).await;
        assert_eq!(n.told.lock().unwrap().asked, [0; 0]);
        assert_eq!(n.serving().await.0, Some(2));
        n.say([(2, Answer::NotHere(Some(3))), (3, Answer::Yes)])
            .await;
        keeps_up(1_100).await;
        assert_eq!(n.guide.known(GROUP), Some(3));
    });
}

#[test]
fn a_message_goes_to_whom_it_is_for() {
    run(async {
        let mut n = net().await;
        let all = |nodes: &[u64], m: &'static [u8]| -> Vec<_> {
            nodes.iter().map(|n| (*n, Bytes::from_static(m))).collect()
        };
        let sorted = |mut v: Vec<(u64, Bytes)>| {
            v.sort();
            v
        };
        n.links.tell_all(b"all");
        assert_eq!(sorted(n.heard().await), all(&[2, 3, 4, 5], b"all"));
        // For a group's leader: to all of its voters while nobody knows who that is.
        n.links.tell(GROUP, b"one");
        assert_eq!(sorted(n.heard().await), all(&[2, 3, 4], b"one"));
        n.links.tell_later(GROUP, b"ack");
        assert_eq!(n.heard().await, []);
        n.links.push();
        assert_eq!(sorted(n.heard().await), all(&[2, 3, 4], b"ack"));
        n.say([(2, Answer::Yes)]).await;
        n.serving().await;
        n.links.tell(GROUP, b"one");
        assert_eq!(n.heard().await, all(&[2], b"one"));
        n.links.tell_later(GROUP, b"ack");
        assert_eq!(n.heard().await, []);
        n.links.push();
        assert_eq!(n.heard().await, all(&[2], b"ack"));
        // One that may wait goes with the next, or when it is pushed.
        n.links.send_later(3, b"late");
        assert_eq!(n.heard().await, []);
        n.links.push();
        assert_eq!(n.heard().await, all(&[3], b"late"));
        // Its own.
        n.links.send(1, b"a");
        n.links.send_later(1, b"b");
        assert_eq!(n.own.try_recv().unwrap(), "a");
        assert_eq!(n.own.try_recv().unwrap(), "b");
        assert_eq!(n.heard().await, []);
    });
}

/// Whoever asked for a database is told when nobody knows whether it was made. A question that changes nothing
/// can be asked again.
#[test]
fn a_node_lost_while_it_creates_a_database_may_have_created_it() {
    run(async {
        let n = net().await;
        let there = Directory(Arc::clone(&n.guide));
        let creates = async || there.create("d", Wanted::default()).await.unwrap_err();
        assert_eq!(
            creates().await.code,
            code::CANNOT_CONNECT_NOW,
            "nobody was asked"
        );
        n.say([(2, Answer::Yes)]).await;
        there.seek().await.unwrap();
        assert_eq!(creates().await.code, code::TRANSACTION_RESOLUTION_UNKNOWN);
        let e = there.find("d").await.unwrap_err();
        assert_eq!(e.code, code::CANNOT_CONNECT_NOW);
    });
}

#[test]
fn clients_are_passed_on_by_all_lanes_in_turn() {
    run(async {
        let (pipes, told) = (Pipes::default(), Arc::<Mutex<Told>>::default());
        let to = |node| Arc::new(Other(node, Arc::clone(&told)));
        let _other = common::start(2, &pipes, &[1], Settings::default(), to(2));
        let (links, _own) = Links::new(1, vec![2]);
        assert!(links.lane(7).is_none());
        let mut lanes = Vec::new();
        let net = common::start_with(1, &pipes, &[2], Settings::default(), to(1), |net| {
            let here = Handle::current();
            lanes.extend((0..3).map(|_| (here.clone(), net.add_lane(&here))));
        });
        let _ = links.network.set(Arc::downgrade(&net));
        let all: Vec<Lane> = lanes.iter().map(|(_, lane)| *lane).collect();
        let _ = links.lanes.set(lanes);
        ms(1_000).await;
        for pid in 0..9 {
            let (_, lane) = links.lane(pid).unwrap();
            assert_eq!(lane, all[pid as usize % 3]);
            assert!(links.open_in(lane, 2).is_some());
        }
    });
}

/// Which fragments a node runs is asked once a connection, also of one that does not know the question.
#[test]
fn a_node_says_once_which_fragments_it_runs() {
    for runs in [Some(3), None] {
        run(async {
            let net = net().await;
            net.told.lock().unwrap().runs = runs;
            for _ in 0..3 {
                let to_2 = Peers::open(&*net.links, Some(2), GROUP).await.unwrap();
                assert_eq!(to_2.knows().await, runs.unwrap_or(0));
            }
            let to_3 = Peers::open(&*net.links, Some(3), GROUP).await.unwrap();
            assert_eq!(to_3.knows().await, runs.unwrap_or(0));
            assert_eq!(net.told.lock().unwrap().asked, [2, 3]);
        });
    }
}
