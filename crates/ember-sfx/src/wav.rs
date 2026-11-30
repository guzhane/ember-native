//! Minimal RIFF/WAVE reader for the bundled Felt tap set: 16-bit PCM, mono or stereo.

use std::fmt;

#[derive(Debug, PartialEq, Eq)]
pub struct WavError(pub &'static str);

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "wav: {}", self.0)
    }
}

impl std::error::Error for WavError {}

/// Decoded samples, interleaved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pcm {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}

impl Pcm {
    /// As interleaved stereo (mono is duplicated to both sides); the HDMI PCM has no mono mode.
    pub fn into_stereo(self) -> Vec<i16> {
        match self.channels {
            1 => self.samples.iter().flat_map(|&s| [s, s]).collect(),
            _ => self.samples,
        }
    }
}

/// Parse a WAV file by walking its chunks (so LIST/fact chunks before `data` are skipped).
pub fn decode(bytes: &[u8]) -> Result<Pcm, WavError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError("not a RIFF/WAVE file"));
    }
    let mut fmt: Option<(u16, u32)> = None;
    let mut off = 12;
    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let len = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap()) as usize;
        let body = bytes
            .get(off + 8..off + 8 + len)
            .ok_or(WavError("truncated chunk"))?;
        match id {
            b"fmt " => {
                if body.len() < 16 {
                    return Err(WavError("short fmt chunk"));
                }
                let le16 = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
                let (format, channels, bits) = (le16(0), le16(2), le16(14));
                let rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
                // 0xFFFE = WAVE_FORMAT_EXTENSIBLE, which still carries plain PCM for 16-bit files.
                if !(format == 1 || format == 0xfffe) || bits != 16 {
                    return Err(WavError("only 16-bit PCM is supported"));
                }
                if !(channels == 1 || channels == 2) {
                    return Err(WavError("only mono or stereo is supported"));
                }
                fmt = Some((channels, rate));
            }
            b"data" => {
                let (channels, rate) = fmt.ok_or(WavError("data before fmt"))?;
                let samples = body
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| i16::from_le_bytes(b))
                    .collect();
                return Ok(Pcm {
                    rate,
                    channels,
                    samples,
                });
            }
            _ => {}
        }
        off += 8 + len + (len & 1); // chunks are word-aligned
    }
    Err(WavError("no data chunk"))
}

#[cfg(test)]
pub fn encode(rate: u32, channels: u16, samples: &[i16], extra_chunk: bool) -> Vec<u8> {
    let mut v = b"RIFF\0\0\0\0WAVE".to_vec();
    if extra_chunk {
        v.extend_from_slice(b"LIST\x03\0\0\0abc\0"); // odd length + pad byte
    }
    v.extend_from_slice(b"fmt \x10\0\0\0");
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&channels.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
    v.extend_from_slice(&(channels * 2).to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&(samples.len() as u32 * 2).to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_mono_with_extra_chunk() {
        let pcm = decode(&encode(48000, 1, &[1, -2, 3], true)).unwrap();
        assert_eq!(
            pcm,
            Pcm {
                rate: 48000,
                channels: 1,
                samples: vec![1, -2, 3]
            }
        );
        assert_eq!(pcm.into_stereo(), vec![1, 1, -2, -2, 3, 3]);
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(decode(b"nope"), Err(WavError("not a RIFF/WAVE file")));
        let mut v = encode(48000, 1, &[1, 2], false);
        v[34] = 8; // bits per sample
        assert!(decode(&v).is_err());
        let full = encode(48000, 2, &[1, 2, 3, 4], false);
        assert_eq!(
            decode(&full[..full.len() - 2]),
            Err(WavError("truncated chunk"))
        );
    }

    #[test]
    fn bundled_sounds_decode() {
        for s in crate::Sound::ALL {
            if let Some(bytes) = s.wav() {
                let pcm = decode(bytes).unwrap();
                assert_eq!(pcm.rate, crate::RATE, "{s:?}");
                assert!(!pcm.samples.is_empty());
            }
        }
    }
}
