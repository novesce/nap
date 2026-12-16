//! Short, stereo-linked crossfade around a missing processed frame.
//! A late result is only known at its deadline. Keeping one ramp of audio
//! here lets us fade the preceding samples without shortening GPU deadlines.

type Stereo = [f32; 2];

#[derive(Clone, Copy, Default)]
struct Pair {
    dry: Stereo,
    wet: Stereo,
}

pub(crate) struct Transition {
    queue: Box<[Pair]>,
    cursor: usize,
    weights: Box<[f32]>,
    level: usize,
    hold: usize,
}

impl Transition {
    pub(crate) fn new(rate: u32, fft: usize) -> Self {
        // 1 ms for music, 0.5 ms for the low-latency 256-point mode.
        let divisor = if fft == 256 { 2000 } else { 1000 };
        let n = ((rate + divisor / 2) / divisor) as usize;
        let weights = (0..=n)
            .map(|i| {
                let x = i as f32 / n as f32;
                x * x * (3. - 2. * x)
            })
            .collect();
        Self {
            queue: vec![Pair::default(); n].into_boxed_slice(),
            cursor: 0,
            weights,
            level: n,
            hold: 0,
        }
    }

    pub(crate) fn delay(&self) -> usize {
        self.queue.len()
    }

    #[inline]
    pub(crate) fn push(&mut self, wet: Option<Stereo>, dry: Stereo) -> Stereo {
        let n = self.delay();
        // Extend the dry interval across bursts. A missing frame reaches
        // the queue exit exactly n steps later, with wet weight zero.
        if wet.is_none() {
            self.hold = n;
        }
        let next = Pair {
            dry,
            wet: wet.unwrap_or(dry),
        };
        let pair = std::mem::replace(&mut self.queue[self.cursor], next);
        self.cursor += 1;
        if self.cursor == n {
            self.cursor = 0;
        }
        let level = self.level;
        if self.hold > 0 {
            self.level = self.level.saturating_sub(1);
            self.hold -= 1;
        } else {
            self.level = (self.level + 1).min(n);
        }
        // Keep steady-state samples bit exact. Complementary gains avoid
        // a volume bump when the processed and dry signals are correlated.
        if level == n {
            return pair.wet;
        }
        if level == 0 {
            return pair.dry;
        }
        let w = self.weights[level];
        std::array::from_fn(|i| pair.dry[i] + w * (pair.wet[i] - pair.dry[i]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_delay_across_rates_and_unchanged_healthy_samples() {
        for (rate, fft, delay) in [
            (48000, 2048, 48),
            (48000, 256, 24),
            (44100, 1024, 44),
            (192000, 8192, 192),
        ] {
            let mut fade = Transition::new(rate, fft);
            assert_eq!(fade.delay(), delay);
            for i in 0..4 * delay {
                let value = |i: usize| [i as f32 * 0.001, -0.7311];
                assert_eq!(
                    fade.push(Some(value(i)), [0.9; 2]),
                    if i < delay { [0.; 2] } else { value(i - delay) }
                );
            }
        }
    }

    #[test]
    fn isolated_and_clustered_losses_fade_in_both_directions() {
        let mut fade = Transition::new(48000, 2048);
        let n = fade.delay();
        let wet = [0.5, -0.25];
        let dry = [-0.5, 0.25];
        let missing = |i| i == 150 || (320..870).contains(&i) || i == 890 || i == 961;
        let mut last = wet;
        for i in 0..1200 {
            let y = fade.push((!missing(i)).then_some(wet), dry);
            if i < n {
                continue;
            }
            let t = i - n;
            if missing(t) {
                assert_eq!(y, dry);
            }
            if t == 150 - n / 2 || t == 150 + n / 2 {
                assert_eq!(y, [0.; 2]);
            }
            if t < 100 || t == 200 || t >= 1010 {
                assert_eq!(y, wet);
            }
            assert!((y[0] - last[0]).abs() <= 1.5 / n as f32 + 1e-6);
            assert_eq!(y[1], -0.5 * y[0]);
            last = y;
        }
    }

    #[test]
    fn bypass_is_unity_through_repeated_misses() {
        let mut fade = Transition::new(48000, 2048);
        let n = fade.delay();
        let sample = |i: usize| [(i as f32).cos(), (i as f32).sin()];
        for i in 0..2048 {
            let y = fade.push((i % 55 != 1).then(|| sample(i)), sample(i));
            if i >= n {
                assert_eq!(y, sample(i - n));
            }
        }
    }
}
