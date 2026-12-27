//! Each logical processor's load over the hour. The original keeps its own (`Histories::cores`), but private and in a
//! shape that has already changed once: this one depends only on the snapshot.

use crate::history::History;
use crate::snapshot::Snapshot;

/// A processor by its group and its number there.
type Key = (u16, u16);

#[derive(Clone, Default)]
pub struct Loads {
    keys: Vec<Key>,
    cores: Vec<History>,
}

impl Loads {
    pub fn push(&mut self, snap: &Snapshot) {
        let d = &snap.devices;
        self.add(d.cores.iter().map(|c| ((c.group, c.index), c.load)).collect(), &d.core_gaps);
    }

    /// `gaps`: listed by Windows, but without a figure this second. A second that was missed is still a second.
    fn add(&mut self, mut loads: Vec<(Key, f32)>, gaps: &[Key]) {
        // a pass with no figure at all keeps what there is
        if loads.is_empty() {
            return;
        }
        loads.extend(gaps.iter().map(|&key| (key, 0.)));
        loads.sort_by_key(|l| l.0);
        loads.dedup_by_key(|l| l.0);
        if !self.keys.iter().eq(loads.iter().map(|(key, _)| key)) {
            // a processor taken offline or back: the others keep their hour
            let mut before: Vec<(Key, History)> = self.keys.drain(..).zip(self.cores.drain(..)).collect();
            for (key, _) in &loads {
                let kept = before.iter().position(|(k, _)| k == key).map(|i| before.swap_remove(i).1);
                self.keys.push(*key);
                self.cores.push(kept.unwrap_or_default());
            }
        }
        for (h, (_, load)) in self.cores.iter_mut().zip(loads) {
            h.push(load);
        }
    }

    // keep the last hour
    pub fn each(&mut self) -> impl Iterator<Item = (Key, &mut History)> {
        self.keys.iter().copied().zip(&mut self.cores)
    }

    /// In the order of their groups and numbers.
    pub fn cores(&self) -> &[History] {
        &self.cores
    }
}

#[cfg(test)]
mod tests {
    use super::Loads;

    #[test]
    fn a_missing_second_and_a_processor_gone_leave_the_others_their_hour() {
        let mut l = Loads::default();
        let points = |l: &Loads, i: usize| l.cores()[i].last_n(9);
        l.add(vec![((0, 0), 10.), ((0, 1), 20.), ((1, 0), 30.)], &[]);
        l.add(vec![((0, 0), 11.), ((1, 0), 31.)], &[(0, 1)]);
        assert_eq!((points(&l, 0), points(&l, 1), points(&l, 2)), (vec![10., 11.], vec![20., 0.], vec![30., 31.]));
        l.add(Vec::new(), &[(0, 0)]);
        assert_eq!(points(&l, 0).len(), 2);
        l.add(vec![((0, 0), 12.), ((1, 0), 32.)], &[]);
        assert_eq!((l.cores().len(), points(&l, 1)), (2, vec![30., 31., 32.]));
        l.add(vec![((0, 0), 13.), ((0, 1), 23.), ((1, 0), 33.)], &[]);
        assert_eq!((points(&l, 1), points(&l, 2).len()), (vec![23.], 4));
    }
}
