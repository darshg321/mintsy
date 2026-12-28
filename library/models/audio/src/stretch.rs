//! Samples on their way into stretches of sound.
use board::Ns;
use std::rc::Rc;

/// A pause this long ends a stretch. Shorter ones are the rounding of rates and of the time when blocks are handed over.
const PAUSE: Ns = 5_000_000;
/// Stretches per second.
const PER_SECOND: u32 = 100;

/// Collects the samples of up to two channels.
#[derive(Default)]
pub(super) struct Stretch {
    rate: u32,
    /// When the first sample since the last pause came, and how many came since then.
    origin: Ns,
    count: u64,
    samples: [Vec<f32>; 2],
}

/// When it began, samples per second, and both channels.
pub(super) type Done = (Ns, u32, [Rc<[f32]>; 2]);

impl Stretch {
    /// Samples follow, the first of them at `time`. Returns what was collected before, if they do not go on from there.
    pub fn begin(&mut self, time: Ns, rate: u32) -> Option<Done> {
        let rate = rate.max(1);
        if self.count > 0 && rate == self.rate && time.abs_diff(self.time(self.count)) < PAUSE {
            return None;
        }
        let done = self.take();
        (self.rate, self.origin, self.count) = (rate, time, 0);
        done
    }
    /// Adds one sample per channel. Returns the stretch that this completes.
    pub fn push(&mut self, frame: [f32; 2]) -> Option<Done> {
        for (samples, sample) in self.samples.iter_mut().zip(frame) {
            samples.push(sample);
        }
        self.count += 1;
        (self.samples[0].len() as u32 >= (self.rate / PER_SECOND).max(1)).then(|| self.take())?
    }
    /// Whatever has been collected.
    pub fn take(&mut self) -> Option<Done> {
        let length = self.samples[0].len();
        if length == 0 {
            return None;
        }
        let start = self.time(self.count - length as u64);
        Some((start, self.rate, self.samples.each_mut().map(|samples| samples.drain(..).collect())))
    }
    /// The next sample begins a new stretch.
    pub fn is_empty(&self) -> bool {
        self.samples[0].is_empty()
    }
    fn time(&self, count: u64) -> Ns {
        self.origin + count * 1_000_000_000 / u64::from(self.rate.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretches_follow_each_other_without_a_gap() {
        let mut stretch = Stretch::default();
        let mut done = Vec::new();
        for frame in 0..4410_u64 {
            if frame % 128 == 0 {
                // a processor hands over blocks, at times that are a little off
                let time = 1_000 + frame * 1_000_000_000 / 44_100 + frame % 7 * 100;
                done.extend(stretch.begin(time, 44_100));
            }
            done.extend(stretch.push([frame as f32, 0.0]));
        }
        assert_eq!(done.len(), 10);
        for (at, (start, rate, [left, _])) in done.iter().enumerate() {
            assert_eq!((*start, *rate, left.len()), (1_000 + at as u64 * 10_000_000, 44_100, 441));
            assert_eq!(left[0], (at * 441) as f32);
        }
        assert!(stretch.is_empty() && stretch.take().is_none());
    }

    #[test]
    fn a_pause_or_another_rate_starts_anew() {
        let mut stretch = Stretch::default();
        assert!(stretch.begin(0, 8_000).is_none() && stretch.push([1.0, 2.0]).is_none());
        let (start, rate, [left, right]) = stretch.begin(50_000_000, 8_000).expect("what came before the pause");
        assert_eq!((start, rate, &left[..], &right[..]), (0, 8_000, &[1.0][..], &[2.0][..]));
        assert!(stretch.push([3.0, 4.0]).is_none());
        assert_eq!(stretch.begin(50_125_000, 16_000).map(|(start, ..)| start), Some(50_000_000));
    }
}
