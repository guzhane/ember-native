//! The ALSA sink: a non-blocking PCM, so a write or a wait never holds the sound thread longer
//! than the player asks (see `player.rs`).

use crate::player::{Sink, SinkError};
use crate::{CHANNELS, RATE};
use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};

/// ~10.6 ms periods, ~42 ms buffer: still under one 60 Hz frame of latency, with extra headroom
/// against underruns/crackles on the Pi's HDMI I2S FIFO.
const PERIOD_FRAMES: i64 = 512;
const BUFFER_FRAMES: i64 = 2048;

struct Out {
    pcm: PCM,
    period: usize,
}

/// Open `device` for 48 kHz stereo S16 playback, non-blocking.
pub(crate) fn open(device: &str) -> Result<Box<dyn Sink>, String> {
    Out::open(device)
        .map(|o| Box::new(o) as Box<dyn Sink>)
        .map_err(|e| e.to_string())
}

impl Out {
    fn open(device: &str) -> alsa::Result<Out> {
        // Non-blocking: open fails with EBUSY instead of waiting while mpv holds the device,
        // and writei returns EAGAIN instead of sleeping until the sink takes frames.
        let pcm = PCM::new(device, Direction::Playback, true)?;
        let period = {
            let hw = HwParams::any(&pcm)?;
            hw.set_access(Access::RWInterleaved)?;
            hw.set_format(Format::s16())?;
            hw.set_channels(CHANNELS as u32)?;
            hw.set_rate(RATE, ValueOr::Nearest)?;
            hw.set_period_size_near(PERIOD_FRAMES, ValueOr::Nearest)?;
            hw.set_buffer_size_near(BUFFER_FRAMES)?;
            pcm.hw_params(&hw)?;
            let hw = pcm.hw_params_current()?;
            if hw.get_rate()? != RATE {
                return Err(alsa::Error::unsupported("48 kHz"));
            }
            hw.get_period_size()?
        };
        {
            // Start as soon as one period is queued instead of waiting for a full buffer.
            let sw = pcm.sw_params_current()?;
            sw.set_start_threshold(period)?;
            // Wake (snd_pcm_wait) only once half the buffer is free, then top it up with two
            // periods: half the wakeups of one per period while the stream is held open with
            // silence, same ~21 ms latency, ~10 ms of margin against an underrun.
            let buffer = pcm.hw_params_current()?.get_buffer_size()?;
            sw.set_avail_min((buffer / 2).max(period))?;
            pcm.sw_params(&sw)?;
        }
        Ok(Out {
            pcm,
            period: period as usize,
        })
    }
}

impl Sink for Out {
    fn period(&self) -> usize {
        self.period
    }

    fn write(&mut self, buf: &[i16]) -> Result<usize, SinkError> {
        let io = self
            .pcm
            .io_i16()
            .map_err(|e| SinkError::Fatal(e.to_string()))?;
        match io.writei(buf) {
            Ok(frames) => Ok(frames),
            Err(e) if is_would_block(&e) => Err(SinkError::WouldBlock),
            // Underrun (EPIPE) or suspend (ESTRPIPE): recover and write again next time.
            Err(e) => match self.pcm.try_recover(e, true) {
                Ok(()) => Ok(0),
                Err(e) if is_would_block(&e) => Err(SinkError::WouldBlock),
                Err(e) => Err(SinkError::Fatal(e.to_string())),
            },
        }
    }

    fn wait(&mut self, ms: u32) {
        // Errors (xrun, unplug) surface on the next write.
        let _ = self.pcm.wait(Some(ms));
    }
}

fn is_would_block(e: &alsa::Error) -> bool {
    std::io::Error::from_raw_os_error(e.errno()).kind() == std::io::ErrorKind::WouldBlock
}

impl Drop for Out {
    fn drop(&mut self) {
        // Discard what's queued (silence or a tail being cut by mute) so the close is immediate.
        let _ = self.pcm.drop();
    }
}
