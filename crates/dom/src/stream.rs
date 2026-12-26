//! Shared between the script producer and the renderer. Only compressed
//! access units cross the document snapshot boundary.
use std::{collections::VecDeque, sync::Arc};

#[derive(Debug)]
pub struct Sample {
    pub config: Arc<[u8]>,
    pub data: Vec<u8>,
    pub pts: f64,
    pub duration: f64,
    pub sync: bool,
}

#[derive(Debug, Default)]
pub struct Input {
    pub pending: Vec<u8>,
    pub init: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct Stream {
    pub video: Input,
    pub played: Vec<(f64, f64)>,
    pub samples: VecDeque<Sample>,
    pub position: f64,
    pub ranges: Vec<(f64, f64)>,
    pub width: u32,
    pub height: u32,
    pub ended: bool,
    pub last_update: f64,
    pub waiting: bool,
    pub reported_end: bool,
    pub reported_error: bool,
    pub failed: bool,
    pub generation: u64,
}

impl Stream {
    /// Keep played ranges sorted and disjoint even when playback seeks backwards.
    pub fn record_played(&mut self, start: f64, end: f64) {
        let first = self.played.partition_point(|r| r.1 < start);
        let after = self.played.partition_point(|r| r.0 <= end);
        if first == after {
            self.played.insert(first, (start, end));
        } else {
            self.played[first] = (
                start.min(self.played[first].0),
                end.max(self.played[after - 1].1),
            );
            self.played.drain(first + 1..after);
        }
    }

    pub fn rebuild_ranges(&mut self) {
        let mut ranges: Vec<_> = self
            .samples
            .iter()
            .map(|s| (s.pts, s.pts + s.duration))
            .collect();
        ranges.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        self.ranges.clear();
        for (start, end) in ranges {
            if let Some(last) = self.ranges.last_mut().filter(|r| start <= r.1 + 0.001) {
                last.1 = last.1.max(end);
            } else {
                self.ranges.push((start, end));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_merges_played_intervals_across_seeks() {
        let mut stream = Stream::default();
        stream.record_played(4., 6.);
        stream.record_played(0., 2.);
        stream.record_played(1., 2.);
        assert_eq!(stream.played, [(0., 2.), (4., 6.)]);
        stream.record_played(2., 4.);
        assert_eq!(stream.played, [(0., 6.)]);
    }
}
