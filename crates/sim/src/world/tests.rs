//! Unit tests of the world: delivery, faults, bounds.
use super::*;

const PROFILE: &str = r#"
schema = 1
name = "t"
status = "provisional"
azs = ["a", "b"]
[net.intra_az]
points = [[0.0, 10.0], [1.0, 10.0]]
[net.pair."a/b"]
points = [[0.0, 100.0], [1.0, 100.0]]
[disk.fsync]
points = [[0.0, 50.0], [1.0, 50.0]]
[s3.standard.put]
points = [[0.0, 1.0], [1.0, 1.0]]
[s3.standard.get]
points = [[0.0, 1.0], [1.0, 1.0]]
[s3.express.put]
points = [[0.0, 1.0], [1.0, 1.0]]
[s3.express.get]
points = [[0.0, 1.0], [1.0, 1.0]]
"#;

/// Node 0 pings node 1 `n` times on start; node 1 fsyncs each ping.
#[derive(Default)]
struct Ping {
    n: u64,
    got: Vec<(SimTime, u64)>,
    durable: Vec<u64>,
    timers: Vec<u64>,
    draw: u64,
}

impl Actor for Ping {
    type Msg = u64;
    fn on_start(&mut self, ctx: &mut Ctx<'_, u64>) {
        self.draw = ctx.rng().next_u64();
        if ctx.me() == 0 {
            for i in 0..self.n {
                ctx.send(1, i);
            }
            ctx.set_timer(Duration::from_micros(5), 9);
        }
    }
    fn on_message(&mut self, ctx: &mut Ctx<'_, u64>, _from: NodeId, msg: u64) {
        self.got.push((ctx.now(), msg));
        ctx.fsync(msg);
    }
    fn on_timer(&mut self, _ctx: &mut Ctx<'_, u64>, timer: u64) {
        self.timers.push(timer);
    }
    fn on_durable(&mut self, _ctx: &mut Ctx<'_, u64>, token: u64) {
        self.durable.push(token);
    }
}

fn world(n: u64, config: Config) -> World<Ping> {
    let p = Profile::parse(PROFILE).unwrap();
    let nodes = vec![
        Ping {
            n,
            ..Ping::default()
        },
        Ping::default(),
    ];
    World::new(p, vec![0, 1], nodes, config)
}

#[test]
fn delivers_after_the_profile_latency_then_fsyncs() {
    let mut w = world(2, Config::new(1));
    let ran = w.run_until(SimTime::from_nanos(1_000_000));
    assert_eq!(ran, w.trace().events());
    let b = w.node(1);
    assert_eq!(
        b.got,
        vec![
            (SimTime::from_nanos(100_000), 0),
            (SimTime::from_nanos(100_000), 1)
        ]
    );
    assert_eq!(b.durable, vec![0, 1]);
    assert_eq!(w.node(0).timers, vec![9]);
    assert_eq!(w.durable()[0], (SimTime::from_nanos(150_000), 1, 0));
    assert_eq!(w.now(), SimTime::from_nanos(1_000_000));
    assert!(!w.step(), "the queue is empty");
    assert_ne!(
        w.node(0).draw,
        w.node(1).draw,
        "each node has its own stream"
    );
    assert!(format!("{w:?}").contains("queued: 0"));
}

#[test]
fn cut_crash_and_loss_drop_messages() {
    let mut w = world(3, Config::new(2));
    w.cut(0, 1);
    w.run_until(SimTime::from_nanos(1_000_000));
    assert!(w.node(1).got.is_empty());
    assert!(w.trace().lines().iter().any(|l| l.contains(" cut ")));

    let mut w = world(3, Config::new(2));
    w.cut(0, 1);
    w.heal();
    w.run_until(SimTime::from_nanos(1_000_000));
    assert_eq!(w.node(1).got.len(), 3, "a healed link delivers");

    let mut w = world(3, Config::new(2));
    w.crash(1);
    w.run_until(SimTime::from_nanos(1_000_000));
    assert!(w.node(1).got.is_empty());
    assert!(w.trace().lines().iter().any(|l| l.contains(" skip ")));

    let mut config = Config::new(2);
    config.loss = 1.0;
    let mut w = world(3, config);
    w.run_until(SimTime::from_nanos(1_000_000));
    assert!(w.node(1).got.is_empty());
    assert!(w.trace().lines().iter().any(|l| l.contains(" lost ")));
}

#[test]
fn duplication_delivers_twice() {
    let mut config = Config::new(3);
    config.duplicate = 1.0;
    let mut w = world(1, config);
    w.run_until(SimTime::from_nanos(1_000_000));
    assert_eq!(w.node(1).got.len(), 2);
}

#[test]
fn keeps_only_the_first_lines_but_hashes_all() {
    let mut config = Config::new(4);
    config.keep_lines = 3;
    let mut w = world(5, config);
    w.run_until(SimTime::from_nanos(1_000_000));
    assert_eq!(w.trace().lines().len(), 3);
    assert!(w.trace().events() > 3);
}

#[test]
#[should_panic(expected = "event queue over its bound of 4")]
fn queue_bound_is_enforced() {
    let mut config = Config::new(5);
    config.max_queued = 4;
    let mut w = world(10, config);
    w.run_until(SimTime::from_nanos(1_000_000));
}

#[test]
#[should_panic(expected = "one AZ per node")]
fn one_az_per_node() {
    let p = Profile::parse(PROFILE).unwrap();
    World::new(
        p,
        vec![0],
        vec![Ping::default(), Ping::default()],
        Config::new(6),
    );
}

#[test]
fn a_restarted_node_starts_again_and_its_earlier_timers_and_writes_never_fire() {
    let mut w = world(2, Config::new(4));
    // Both started; node 0's timer is due at 5 µs, the pings land at 100 µs.
    w.run_until(SimTime::from_nanos(1_000));
    w.crash(0);
    assert!(w.is_down(0));
    w.restart(0, |a, _| a.n = 0);
    assert!(!w.is_down(0));
    // Node 1 has the pings and their fsyncs are due at 150 µs: it crashes before.
    w.run_until(SimTime::from_nanos(120_000));
    assert_eq!(w.node(1).got.len(), 2);
    w.crash(1);
    w.restart(1, |a, _| *a = Ping::default());
    w.node_mut(1).n = 0;
    w.run_until(SimTime::from_nanos(1_000_000));
    assert_eq!(
        w.node(0).timers,
        vec![9],
        "the first life's timer never fires"
    );
    assert!(
        w.node(1).durable.is_empty(),
        "the first life's writes never complete"
    );
    assert!(w.trace().lines().iter().any(|l| l.contains(" restart 1")));
}

#[test]
#[should_panic(expected = "only a crashed node restarts")]
fn a_running_node_cannot_restart() {
    let mut w = world(0, Config::new(5));
    w.restart(0, |_, _| {});
}

#[test]
fn a_checked_run_sees_the_world_after_every_event() {
    let mut w = world(2, Config::new(1));
    let mut seen = Vec::new();
    let ran = w.run_until_checked(SimTime::from_nanos(1_000_000), |w| {
        seen.push((w.trace().events(), w.node(1).got.len()));
    });
    assert_eq!(ran, w.trace().events());
    assert_eq!(seen.len() as u64, ran);
    for (i, (events, _)) in seen.iter().enumerate() {
        assert_eq!(*events, i as u64 + 1, "after event {}", i + 1);
    }
    assert_eq!(seen.last().map(|s| s.1), Some(2));
}
