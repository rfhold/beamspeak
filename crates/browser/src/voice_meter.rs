use beamspeak_voice::vad::{SPEAKING_DB, VoiceGate};
use web_sys::{AnalyserNode, AudioContext, MediaStream, MediaStreamAudioSourceNode};

/// About 40 ms, so that nothing is missed between ticks.
const SAMPLES: u32 = 2048;
/// In ticks.
const HOLD: u32 = 5;

/// Tells whether someone is talking on a stream.
pub struct VoiceMeter {
    source: MediaStreamAudioSourceNode,
    analyser: AnalyserNode,
    samples: Vec<f32>,
    gate: VoiceGate,
}

impl VoiceMeter {
    pub fn new(context: Option<&AudioContext>, stream: &MediaStream) -> Option<Self> {
        let context = context?;
        let source = context.create_media_stream_source(stream).ok()?;
        let analyser = context.create_analyser().ok()?;
        analyser.set_fft_size(SAMPLES);
        source.connect_with_audio_node(&analyser).ok()?;
        Some(Self {
            source,
            analyser,
            samples: vec![0.0; SAMPLES as usize],
            gate: VoiceGate::new(SPEAKING_DB, HOLD),
        })
    }

    /// Call once per tick.
    pub fn is_speaking(&mut self) -> bool {
        self.analyser.get_float_time_domain_data(&mut self.samples);
        self.gate.open(&self.samples)
    }
}

impl Drop for VoiceMeter {
    fn drop(&mut self) {
        let _ = self.source.disconnect();
    }
}
