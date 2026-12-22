//! What breaks a world's machines and network, and what ends that.

use super::*;

impl World {
    /// Whether the machine runs.
    pub fn is_up(&self, i: usize) -> bool {
        self.machines[i].until <= self.step
    }

    /// Whether a stopped process goes on in the next step.
    pub fn wakes(&self, i: usize) -> bool {
        self.machines[i].until <= self.step + 1 && self.machines[i].p.state().asleep
    }

    /// The operating system stops the process for `steps`.
    pub fn pause(&mut self, i: usize, steps: u64) {
        self.machines[i].until = self.step + steps;
        self.machines[i].p.state().asleep = true;
        self.counts.pauses += 1;
    }

    /// The machines that do not hear each other.
    pub fn set_cut(&mut self, cut: &BTreeSet<(usize, usize)>) {
        self.cut.clone_from(cut);
    }

    /// No faults from here on.
    pub fn no_faults(&mut self) {
        self.chaos = false;
        self.cell.calm();
        self.rest.iter().for_each(prepared::calm);
        self.cut.clear();
        for m in &mut self.machines {
            m.until = m.until.min(self.step);
        }
    }

    pub(super) fn disturb(&mut self) {
        let i = self.rng.below(3) as usize;
        let up = self.machines[i].until <= self.step;
        let all_up = self.machines.iter().all(|m| m.until <= self.step);
        if up && all_up && self.rng.chance(0.001) {
            let down = 20 + self.rng.below(600);
            self.crash(i, down);
        }
        if up && all_up && self.rng.chance(0.0007) {
            self.machines[i].until = self.step + 100 + self.rng.below(900);
            self.counts.pauses += 1;
        }
        if self.cut.is_empty() && self.rng.chance(0.001) {
            for j in (0..3).filter(|&j| j != i) {
                self.cut.insert((i, j));
                if self.rng.chance(0.8) {
                    self.cut.insert((j, i));
                }
            }
            self.counts.cuts += 1;
        } else if !self.cut.is_empty() && self.rng.chance(0.002) {
            self.cut.clear();
        }
    }

    /// Kills the process of machine `i`; another starts `down` steps later on what was synced.
    pub fn crash(&mut self, i: usize, down: u64) {
        let m = &mut self.machines[i];
        let Some(node) = m.p.state().node.take() else {
            return;
        };
        let mut disk = node.into_disk();
        disk.crash(&mut self.rng);
        m.disk = Some(disk);
        m.until = self.step + down;
        m.syncs.clear();
        let clients = m.clients.drain(..);
        let rounds = m.folders.values_mut().filter_map(|f| f.round.take());
        let rounds = rounds.map(|r| -> Work { Box::pin(async { drop(r.await) }) });
        for w in clients.chain(rounds) {
            if self.rng.chance(0.5) {
                let until = self.step + self.rng.below(200);
                self.ghosts.push((until, w));
            }
        }
        self.counts.crashes += 1;
    }
}
