//! Sums overlapping sounds into stereo periods.

use std::sync::Arc;

struct Voice {
    samples: Arc<[i16]>,
    pos: usize,
}

/// Active voices. Pure arithmetic, so the ALSA thread stays a thin loop around it.
#[derive(Default)]
pub struct Mixer {
    voices: Vec<Voice>,
    /// Scratch accumulator, kept to avoid an allocation per period.
    acc: Vec<i32>,
}

/// More simultaneous voices than this means a key is held and repeating: drop the oldest
/// rather than let a pile-up clip.
const MAX_VOICES: usize = 4;

impl Mixer {
    pub fn add(&mut self, samples: Arc<[i16]>) {
        if self.voices.len() == MAX_VOICES {
            self.voices.remove(0);
        }
        self.voices.push(Voice { samples, pos: 0 });
    }

    pub fn clear(&mut self) {
        self.voices.clear();
    }

    pub fn is_idle(&self) -> bool {
        self.voices.is_empty()
    }

    /// Fill `out` (interleaved stereo) with the mix scaled by `gain`, silence where nothing
    /// plays, and retire finished voices.
    pub fn fill(&mut self, out: &mut [i16], gain: f32) {
        let acc = &mut self.acc;
        acc.clear();
        acc.resize(out.len(), 0);
        for v in &mut self.voices {
            let n = (v.samples.len() - v.pos).min(out.len());
            for (a, &s) in acc.iter_mut().zip(&v.samples[v.pos..v.pos + n]) {
                *a += s as i32;
            }
            v.pos += n;
        }
        self.voices.retain(|v| v.pos < v.samples.len());
        for (o, &a) in out.iter_mut().zip(acc.iter()) {
            *o = (a as f32 * gain).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_and_retires() {
        let mut m = Mixer::default();
        m.add(Arc::from(vec![100i16, 100, 200, 200]));
        m.add(Arc::from(vec![1i16, 1]));
        let mut out = [0i16; 2];
        m.fill(&mut out, 1.0);
        assert_eq!(out, [101, 101]);
        m.fill(&mut out, 1.0);
        assert_eq!(out, [200, 200]);
        assert!(m.is_idle());
        m.fill(&mut out, 1.0);
        assert_eq!(out, [0, 0], "silence once idle");
    }

    #[test]
    fn clips_instead_of_wrapping() {
        let mut m = Mixer::default();
        m.add(Arc::from(vec![30000i16, -30000]));
        m.add(Arc::from(vec![30000i16, -30000]));
        let mut out = [0i16; 2];
        m.fill(&mut out, 1.0);
        assert_eq!(out, [i16::MAX, i16::MIN]);
    }

    #[test]
    fn caps_voices() {
        let mut m = Mixer::default();
        for _ in 0..10 {
            m.add(Arc::from(vec![1i16, 1]));
        }
        let mut out = [0i16; 2];
        m.fill(&mut out, 1.0);
        assert_eq!(out, [MAX_VOICES as i16; 2]);
    }
}
