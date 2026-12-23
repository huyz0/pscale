//! What the system says of the machine's cores, and how helpers stand back on them.

use std::fs;

/// Threads of all processes that run or want a core now, this one not counted.
pub fn running() -> Option<usize> {
    parse(&fs::read_to_string("/proc/loadavg").ok()?)
}

/// `0.20 0.18 0.12 1/80 11206`: the number before the slash.
fn parse(loadavg: &str) -> Option<usize> {
    let (running, _) = loadavg.split(' ').nth(3)?.split_once('/')?;
    Some(running.parse::<usize>().ok()?.saturating_sub(1))
}

/// The machine's cores, those this process may not use too.
pub fn online() -> usize {
    let cores = fs::read_to_string("/sys/devices/system/cpu/online").unwrap_or_default();
    count(&cores)
}

/// `0-3,8`: how many that is.
fn count(list: &str) -> usize {
    let cores = |range: &str| {
        let (from, to) = range.split_once('-').unwrap_or((range, range));
        Some(to.parse::<usize>().ok()? + 1 - from.parse::<usize>().ok()?)
    };
    list.trim().split(',').filter_map(cores).sum()
}

/// From now on this thread runs only where no other wants to: one that wakes for a short
/// statement takes its core at once, where an equal would wait some milliseconds for it.
#[allow(unsafe_code)]
pub fn only_idle() {
    let param = libc::sched_param { sched_priority: 0 };
    // SAFETY: `param` is a valid `sched_param` for the call, which keeps no pointer to it and
    // changes only how the calling thread is scheduled.
    // Where it is refused the thread stays an equal, which is slower for others and not wrong.
    let _ = unsafe { libc::sched_setscheduler(0, libc::SCHED_IDLE, &param) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_system_says() {
        assert_eq!(parse("0.20 0.18 0.12 3/80 11206\n"), Some(2));
        assert_eq!((parse(""), parse("1 2 3 x/80 1")), (None, None));
        assert_eq!((count("0-3,8\n"), count("5"), count("")), (5, 1, 0));
        let cores = fs::read_to_string("/proc/cpuinfo").unwrap();
        let cores = cores.lines().filter(|l| l.starts_with("processor"));
        assert_eq!(online(), cores.count());
        assert!(running().is_some());
    }

    #[test]
    fn a_thread_stands_back() {
        // `SCHED_IDLE` is 5; the test has a thread of its own.
        let policy = || {
            let all = fs::read_to_string("/proc/thread-self/stat").unwrap();
            let after_name = all.rsplit(')').next().unwrap();
            after_name.split_whitespace().nth(38).map(str::to_owned)
        };
        assert_eq!(policy().as_deref(), Some("0"));
        only_idle();
        assert_eq!(policy().as_deref(), Some("5"));
    }
}
