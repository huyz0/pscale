//! The deterministic scheduler: nodes, a network, disks and faults, driven
//! one event at a time in virtual time.
//!
//! Every event carries `(time, sequence)`, and the queue pops in that order,
//! so two runs of one seed process the same events in the same order. Every
//! latency is drawn from the profile with the world's seeded stream, in the
//! order effects are emitted. The trace hashes every processed event, so a
//! difference between two runs is visible as a different hash.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};
use std::fmt::{self, Debug};
use std::time::Duration;

use crate::entropy::Entropy;
use crate::profile::Profile;
use crate::time::{Clock, SimTime};

/// A node's index in the world.
pub type NodeId = usize;

/// A node's behaviour. Handlers run one at a time and act only through
/// their [`Ctx`]; they never block, sleep or read a real clock.
pub trait Actor {
    /// The messages nodes exchange.
    type Msg: Clone + Debug;

    /// Runs once, at time zero.
    fn on_start(&mut self, ctx: &mut Ctx<'_, Self::Msg>);
    /// A message arrived.
    fn on_message(&mut self, ctx: &mut Ctx<'_, Self::Msg>, from: NodeId, msg: Self::Msg);
    /// A timer set with [`Ctx::set_timer`] fired.
    fn on_timer(&mut self, ctx: &mut Ctx<'_, Self::Msg>, timer: u64);
    /// A write started with [`Ctx::fsync`] is durable.
    fn on_durable(&mut self, ctx: &mut Ctx<'_, Self::Msg>, token: u64);
}

enum Effect<M> {
    Send { to: NodeId, msg: M },
    Timer { after: Duration, id: u64 },
    Fsync { token: u64 },
}

/// What a handler can do: send, set a timer, start a durable write, read the
/// time and draw randomness. Effects take place when the handler returns.
pub struct Ctx<'a, M> {
    me: NodeId,
    now: SimTime,
    rng: &'a mut Entropy,
    effects: Vec<Effect<M>>,
}

impl<M> Ctx<'_, M> {
    /// The node this handler runs on.
    pub fn me(&self) -> NodeId {
        self.me
    }

    /// Sends `msg` to `to`; the network may delay, drop or duplicate it.
    pub fn send(&mut self, to: NodeId, msg: M) {
        self.effects.push(Effect::Send { to, msg });
    }

    /// Fires [`Actor::on_timer`] with `id` after `after`.
    pub fn set_timer(&mut self, after: Duration, id: u64) {
        self.effects.push(Effect::Timer { after, id });
    }

    /// Starts a durable write; [`Actor::on_durable`] fires with `token` when
    /// the disk has it.
    pub fn fsync(&mut self, token: u64) {
        self.effects.push(Effect::Fsync { token });
    }

    /// The node's own seeded randomness, such as for election jitter.
    pub fn rng(&mut self) -> &mut Entropy {
        self.rng
    }
}

impl<M> Clock for Ctx<'_, M> {
    fn now(&self) -> SimTime {
        self.now
    }
}

enum Event<M> {
    Start { node: NodeId },
    Deliver { from: NodeId, to: NodeId, msg: M },
    Timer { node: NodeId, id: u64, life: u64 },
    Durable { node: NodeId, token: u64, life: u64 },
}

// Written by hand so that the trace, and every pinned seed's hash, leaves out the life.
impl<M: Debug> Debug for Event<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Event::Start { node } => f.debug_struct("Start").field("node", node).finish(),
            Event::Deliver { from, to, msg } => f
                .debug_struct("Deliver")
                .field("from", from)
                .field("to", to)
                .field("msg", msg)
                .finish(),
            Event::Timer { node, id, .. } => f
                .debug_struct("Timer")
                .field("node", node)
                .field("id", id)
                .finish(),
            Event::Durable { node, token, .. } => f
                .debug_struct("Durable")
                .field("node", node)
                .field("token", token)
                .finish(),
        }
    }
}

impl<M> Event<M> {
    fn node(&self) -> NodeId {
        match self {
            Event::Start { node } | Event::Timer { node, .. } | Event::Durable { node, .. } => {
                *node
            }
            Event::Deliver { to, .. } => *to,
        }
    }
}

struct Scheduled<M> {
    at: SimTime,
    seq: u64,
    event: Event<M>,
}

impl<M> PartialEq for Scheduled<M> {
    fn eq(&self, other: &Self) -> bool {
        (self.at, self.seq) == (other.at, other.seq)
    }
}
impl<M> Eq for Scheduled<M> {}
impl<M> PartialOrd for Scheduled<M> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<M> Ord for Scheduled<M> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.at, self.seq).cmp(&(other.at, other.seq))
    }
}

/// FNV-1a over every processed event, plus the first lines kept for
/// reading a failure.
#[derive(Debug, Clone)]
pub struct Trace {
    hash: u64,
    events: u64,
    lines: Vec<String>,
    keep: usize,
}

impl Trace {
    fn new(keep: usize) -> Self {
        Self {
            hash: 0xCBF2_9CE4_8422_2325,
            events: 0,
            lines: Vec::new(),
            keep,
        }
    }

    fn record(&mut self, line: String) {
        for b in line.bytes().chain(std::iter::once(b'\n')) {
            self.hash = (self.hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3);
        }
        self.events += 1;
        if self.lines.len() < self.keep {
            self.lines.push(line);
        }
    }

    /// The hash of every event processed so far.
    pub fn hash(&self) -> u64 {
        self.hash
    }

    /// How many events were processed.
    pub fn events(&self) -> u64 {
        self.events
    }

    /// The first events, as text, up to the world's `keep` limit.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }
}

/// Knobs of a world: its bounds and its faults.
#[derive(Debug, Clone)]
pub struct Config {
    /// The seed every draw derives from.
    pub seed: u64,
    /// Probability that a message is dropped.
    pub loss: f64,
    /// Probability that a delivered message is delivered twice.
    pub duplicate: f64,
    /// Most events queued at once; past it the world panics, because an
    /// unbounded queue is a scenario bug, not a result.
    pub max_queued: usize,
    /// Trace lines kept as text.
    pub keep_lines: usize,
}

impl Config {
    /// No faults, a queue bound of a million events, the first 10,000 lines kept.
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            loss: 0.0,
            duplicate: 0.0,
            max_queued: 1_000_000,
            keep_lines: 10_000,
        }
    }
}

/// A simulated cluster of actors.
pub struct World<A: Actor> {
    nodes: Vec<A>,
    az: Vec<usize>,
    down: Vec<bool>,
    /// Per node, how many times it restarted: timers and disk writes of an earlier life
    /// never fire.
    life: Vec<u64>,
    cut: BTreeSet<(NodeId, NodeId)>,
    profile: Profile,
    config: Config,
    net_rng: Entropy,
    node_rngs: Vec<Entropy>,
    queue: BinaryHeap<Reverse<Scheduled<A::Msg>>>,
    seq: u64,
    now: SimTime,
    trace: Trace,
    durable: Vec<(SimTime, NodeId, u64)>,
}

impl<A: Actor> fmt::Debug for World<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("World")
            .field("now", &self.now)
            .field("nodes", &self.nodes.len())
            .field("queued", &self.queue.len())
            .finish()
    }
}

impl<A: Actor> World<A> {
    /// A world of `nodes`, node `i` in AZ `az[i]` of `profile`, each started
    /// at time zero.
    pub fn new(profile: Profile, az: Vec<usize>, nodes: Vec<A>, config: Config) -> Self {
        assert_eq!(az.len(), nodes.len(), "one AZ per node");
        assert!(
            az.iter().all(|&z| z < profile.azs().len()),
            "AZ index out of range"
        );
        let mut root = Entropy::new(config.seed);
        let net_rng = root.fork();
        let node_rngs = (0..nodes.len()).map(|_| root.fork()).collect();
        let n = nodes.len();
        let mut world = Self {
            nodes,
            az,
            down: vec![false; n],
            life: vec![0; n],
            cut: BTreeSet::new(),
            profile,
            trace: Trace::new(config.keep_lines),
            config,
            net_rng,
            node_rngs,
            queue: BinaryHeap::new(),
            seq: 0,
            now: SimTime::ZERO,
            durable: Vec::new(),
        };
        for node in 0..n {
            world.schedule(SimTime::ZERO, Event::Start { node });
        }
        world
    }

    fn schedule(&mut self, at: SimTime, event: Event<A::Msg>) {
        assert!(
            self.queue.len() < self.config.max_queued,
            "event queue over its bound of {}",
            self.config.max_queued
        );
        self.seq += 1;
        self.queue.push(Reverse(Scheduled {
            at,
            seq: self.seq,
            event,
        }));
    }

    /// The current simulated time.
    pub fn now(&self) -> SimTime {
        self.now
    }

    /// Node `i`'s state, for assertions.
    pub fn node(&self, i: NodeId) -> &A {
        &self.nodes[i]
    }

    /// The trace so far.
    pub fn trace(&self) -> &Trace {
        &self.trace
    }

    /// Every completed durable write, `(time, node, token)`, in order: the
    /// ground truth an oracle checks a protocol's claims against. Kept whole,
    /// so a world's memory grows with its fsyncs: size a run to its seed.
    pub fn durable(&self) -> &[(SimTime, NodeId, u64)] {
        &self.durable
    }

    /// Stops every message from `a` to `b` until [`World::heal`].
    pub fn cut(&mut self, a: NodeId, b: NodeId) {
        self.cut.insert((a, b));
    }

    /// Cuts every link between the two sets, both ways.
    pub fn partition(&mut self, left: &[NodeId], right: &[NodeId]) {
        for &a in left {
            for &b in right {
                self.cut(a, b);
                self.cut(b, a);
            }
        }
    }

    /// Restores every cut link.
    pub fn heal(&mut self) {
        self.cut.clear();
    }

    /// Stops a node for good: nothing reaches it, its timers and disk
    /// writes never complete, and it sends nothing more.
    pub fn crash(&mut self, node: NodeId) {
        self.down[node] = true;
    }

    /// Brings a crashed node back as a new life: `reset` replaces its state (typically with
    /// what its disk kept, read back by its own start), then [`Actor::on_start`] runs.
    /// Messages already in flight to it may still arrive; its earlier timers and unfinished
    /// disk writes never complete.
    pub fn restart(&mut self, node: NodeId, reset: impl FnOnce(&mut A, &mut Entropy)) {
        assert!(self.down[node], "only a crashed node restarts");
        self.down[node] = false;
        self.life[node] += 1;
        reset(&mut self.nodes[node], &mut self.node_rngs[node]);
        self.trace.record(format!("{} restart {node}", self.now));
        self.schedule(self.now, Event::Start { node });
    }

    /// Whether `node` is crashed.
    pub fn is_down(&self, node: NodeId) -> bool {
        self.down[node]
    }

    /// Node `i`'s state, to inject faults such as a crash of its disk.
    pub fn node_mut(&mut self, i: NodeId) -> &mut A {
        &mut self.nodes[i]
    }

    /// Processes the next event. False when the queue is empty.
    pub fn step(&mut self) -> bool {
        let Some(Reverse(next)) = self.queue.pop() else {
            return false;
        };
        self.now = next.at;
        let node = next.event.node();
        let stale = match next.event {
            Event::Timer { life, .. } | Event::Durable { life, .. } => life != self.life[node],
            _ => false,
        };
        if self.down[node] || stale {
            self.trace
                .record(format!("{} skip {:?}", self.now, next.event));
            return true;
        }
        if let Event::Deliver { from, to, .. } = &next.event
            && self.cut.contains(&(*from, *to))
        {
            self.trace
                .record(format!("{} cut {:?}", self.now, next.event));
            return true;
        }
        self.trace.record(format!("{} {:?}", self.now, next.event));
        let mut ctx = Ctx {
            me: node,
            now: self.now,
            rng: &mut self.node_rngs[node],
            effects: Vec::new(),
        };
        let actor = &mut self.nodes[node];
        match next.event {
            Event::Start { .. } => actor.on_start(&mut ctx),
            Event::Deliver { from, msg, .. } => actor.on_message(&mut ctx, from, msg),
            Event::Timer { id, .. } => actor.on_timer(&mut ctx, id),
            Event::Durable { token, .. } => {
                self.durable.push((self.now, node, token));
                actor.on_durable(&mut ctx, token);
            }
        }
        let effects = ctx.effects;
        for effect in effects {
            self.apply(node, effect);
        }
        true
    }

    fn apply(&mut self, from: NodeId, effect: Effect<A::Msg>) {
        match effect {
            Effect::Send { to, msg } => {
                if self.net_rng.chance(self.config.loss) {
                    self.trace
                        .record(format!("{} lost {from}->{to} {msg:?}", self.now));
                    return;
                }
                let copies = if self.net_rng.chance(self.config.duplicate) {
                    2
                } else {
                    1
                };
                for _ in 0..copies {
                    let delay = self
                        .profile
                        .net(self.az[from], self.az[to])
                        .sample(&mut self.net_rng);
                    let msg = msg.clone();
                    self.schedule(self.now + delay, Event::Deliver { from, to, msg });
                }
            }
            Effect::Timer { after, id } => {
                let life = self.life[from];
                self.schedule(
                    self.now + after,
                    Event::Timer {
                        node: from,
                        id,
                        life,
                    },
                )
            }
            Effect::Fsync { token } => {
                let delay = self.profile.fsync().sample(&mut self.net_rng);
                let life = self.life[from];
                self.schedule(
                    self.now + delay,
                    Event::Durable {
                        node: from,
                        token,
                        life,
                    },
                );
            }
        }
    }

    /// Processes events until the queue is empty or the next one is later
    /// than `until`; returns how many ran.
    pub fn run_until(&mut self, until: SimTime) -> u64 {
        self.run_until_checked(until, |_| {})
    }

    /// [`Self::run_until`], calling `check` on the world after every event: where an
    /// invariant over the simulated state is asserted.
    pub fn run_until_checked(&mut self, until: SimTime, mut check: impl FnMut(&Self)) -> u64 {
        let mut ran = 0;
        while self.queue.peek().is_some_and(|Reverse(s)| s.at <= until) {
            self.step();
            check(self);
            ran += 1;
        }
        if self.now < until {
            self.now = until;
        }
        ran
    }
}

#[cfg(test)]
mod tests;
