//! Minimal safe wrapper over libopus (linked from Homebrew via opusic-sys).

use opusic_sys as sys;

pub struct Decoder {
    st: *mut sys::OpusDecoder,
    channels: usize,
}

// libopus state is plain memory; we only use it from one task at a time.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(rate: i32, channels: usize) -> anyhow::Result<Self> {
        let mut err = 0;
        let st = unsafe { sys::opus_decoder_create(rate, channels as i32, &mut err) };
        anyhow::ensure!(err == sys::OPUS_OK && !st.is_null(), "opus decoder init failed ({err})");
        Ok(Self { st, channels })
    }

    /// Decode one packet into interleaved f32; returns samples per channel.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> anyhow::Result<usize> {
        let max_frame = 5760; // 120 ms at 48 kHz
        out.resize(max_frame * self.channels, 0.0);
        let n = unsafe { sys::opus_decode_float(self.st, packet.as_ptr(), packet.len() as i32, out.as_mut_ptr(), max_frame as i32, 0) };
        anyhow::ensure!(n >= 0, "opus decode error {n}");
        out.truncate(n as usize * self.channels);
        Ok(n as usize)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { sys::opus_decoder_destroy(self.st) }
    }
}

pub struct Encoder {
    st: *mut sys::OpusEncoder,
}

unsafe impl Send for Encoder {}

impl Encoder {
    /// Mono, 48 kHz, VoIP tuned.
    pub fn new() -> anyhow::Result<Self> {
        let mut err = 0;
        let st = unsafe { sys::opus_encoder_create(48_000, 1, sys::OPUS_APPLICATION_VOIP, &mut err) };
        anyhow::ensure!(err == sys::OPUS_OK && !st.is_null(), "opus encoder init failed ({err})");
        Ok(Self { st })
    }

    /// Encode exactly one 20 ms frame (960 mono samples).
    pub fn encode(&mut self, pcm: &[f32]) -> anyhow::Result<Vec<u8>> {
        let mut buf = vec![0u8; 1500];
        let n = unsafe { sys::opus_encode_float(self.st, pcm.as_ptr(), pcm.len() as i32, buf.as_mut_ptr(), buf.len() as i32) };
        anyhow::ensure!(n >= 0, "opus encode error {n}");
        buf.truncate(n as usize);
        Ok(buf)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { sys::opus_encoder_destroy(self.st) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut enc = Encoder::new().unwrap();
        let mut dec = Decoder::new(48_000, 2).unwrap();
        let tone: Vec<f32> = (0..960).map(|i| (i as f32 * 440.0 * 2.0 * std::f32::consts::PI / 48_000.0).sin() * 0.3).collect();
        let pkt = enc.encode(&tone).unwrap();
        assert!(!pkt.is_empty());
        let mut out = Vec::new();
        assert_eq!(dec.decode(&pkt, &mut out).unwrap(), 960);
        assert_eq!(out.len(), 1920);
    }
}
