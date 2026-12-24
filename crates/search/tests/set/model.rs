//! Edits in any order against what each segment holds.

use super::*;

/// A stretch of the log that a segment holds the commits of, of one build of the index. The
/// rows from before the build are the stretch that ends where it started.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Holds {
    build: u64,
    from: (u64, u64),
    to: (u64, u64),
}

#[derive(Clone, Debug)]
enum Step {
    Fold { late: bool },
    Seal { with_merge: bool },
    CatchUp,
    Merge { at: usize, len: usize },
    Install,
    Complete,
    Rebuild { ago: u64 },
    Drop,
    Invalidate,
    ChangeLog { back: u64 },
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => any::<bool>().prop_map(|late| Step::Fold { late }),
        4 => any::<bool>().prop_map(|with_merge| Step::Seal { with_merge }),
        3 => Just(Step::CatchUp),
        2 => (0..5usize, 1..4usize).prop_map(|(at, len)| Step::Merge { at, len }),
        2 => Just(Step::Install),
        3 => Just(Step::Complete),
        1 => (0..3u64).prop_map(|ago| Step::Rebuild { ago }),
        1 => Just(Step::Drop),
        1 => Just(Step::Invalidate),
        2 => (0..4u64).prop_map(|back| Step::ChangeLog { back }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    /// Seals, merges and builds are made at one time and handed in at another, whatever happened
    /// between. An index that may be searched holds every commit once, in order.
    #[test]
    fn a_usable_index_lacks_nothing(steps in prop::collection::vec(step(), 1..60)) {
        let mut set = IndexSet::new(7, 100);
        let mut holds: BTreeMap<u64, Holds> = BTreeMap::new();
        let mut next = 0;
        let mut new = |h: Holds, holds: &mut BTreeMap<u64, Holds>| {
            next += 1;
            holds.insert(next, h);
            segment(next)
        };
        // Where each log was left, and where the next was taken up.
        let (mut ends, mut begins) = (Vec::new(), Vec::new());
        // Made and not handed in yet.
        let mut sealed: Vec<Seal> = Vec::new();
        let mut merged: Option<Merge> = None;
        let mut built: Vec<(u64, Segment)> = Vec::new();
        for step in steps {
            let (log, now) = (set.log(), set.position());
            let index = set.get(A).cloned();
            match step {
                Step::Rebuild { ago } => {
                    let from = now - ago;
                    let build = match index {
                        Some(_) => set.rebuild(A, b"1", 1, from),
                        None => set.create(A, b"1", 1, from),
                    };
                    let build = build.unwrap();
                    built.push((build, new(Holds { build, from: (0, 0), to: (log, from) }, &mut holds)));
                }
                Step::Fold { late } => {
                    let to = now + 1;
                    let seal = if late { sealed.first().cloned() } else {
                        index.map(|i| Seal {
                            build: i.build,
                            log,
                            from: i.reached,
                            to,
                            segments: vec![new(Holds { build: i.build, from: (log, i.reached), to: (log, to) }, &mut holds)],
                            horizon: 0,
                            merge: merged.clone(),
                        })
                    };
                    // One that another leader made as well may still come.
                    sealed.extend(seal.clone());
                    set.fold(to, seal.map(|s| (A, s)).into_iter().collect()).unwrap();
                }
                Step::Seal { with_merge } => sealed.extend(index.map(|i| Seal {
                    build: i.build,
                    log,
                    from: i.reached,
                    to: now,
                    segments: vec![new(Holds { build: i.build, from: (log, i.reached), to: (log, now) }, &mut holds)],
                    horizon: 0,
                    merge: merged.clone().filter(|_| with_merge),
                })),
                Step::CatchUp => {
                    if let Some(s) = sealed.pop() {
                        let _ = set.catch_up(A, s);
                    }
                }
                Step::Merge { at, len } => {
                    let run = index.as_ref().and_then(|i| i.segments.get(at..at + len));
                    if let Some(run) = run {
                        let of: Vec<Holds> = run.iter().map(|s| holds[&s.heap]).collect();
                        let h = Holds { to: of[len - 1].to, ..of[0] };
                        let sources: Vec<_> = run.iter().map(Segment::id).collect();
                        merged = Some(merge(&sources, new(h, &mut holds), 0));
                    }
                }
                Step::Install => {
                    if let Some(m) = merged.take() {
                        let _ = set.merge(A, &m);
                    }
                }
                Step::Complete => {
                    if let Some((build, s)) = built.pop() {
                        // Some are kept in the set first.
                        let _ = if build % 2 == 0 {
                            set.build(A, build, s).and_then(|()| set.complete(A, build, vec![]))
                        } else {
                            set.complete(A, build, vec![s])
                        };
                    }
                }
                Step::Drop => { set.remove(A); }
                Step::Invalidate => { let _ = set.invalidate(A); }
                Step::ChangeLog { back } => {
                    set.change_log(now - back);
                    ends.push((log, now));
                    begins.push((log + 1, now - back));
                }
            }
            let bytes = set.encode(&mac()).unwrap();
            prop_assert_eq!(&IndexSet::decode(7, &bytes, &mac()).unwrap(), &set);
            let Some(index) = set.get(A).filter(|i| i.usable(1).is_ok()) else {
                continue;
            };
            let mut at = (0, 0);
            for s in &index.segments {
                let h = holds[&s.heap];
                while h.from != at {
                    let end = ends.iter().position(|e| *e == at);
                    prop_assert!(end.is_some(), "a gap or a repeat at {at:?}: {h:?}");
                    at = begins[end.unwrap()];
                }
                prop_assert_eq!(h.build, index.build);
                at = h.to;
            }
            while let Some(end) = ends.iter().position(|e| *e == at) {
                at = begins[end];
            }
            prop_assert_eq!(at, (set.log(), set.position()));
        }
    }
}
