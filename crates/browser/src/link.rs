//! A WebRTC voice connection, to the relay or to one other participant.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use beamspeak_core::{Call, IceServer, voice_number};
use beamspeak_voice::proximity::Gains;
use gloo_timers::future::TimeoutFuture;
use js_sys::Array;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AudioContext, ChannelCountMode, Event, GainNode, HtmlAudioElement, MediaStream,
    MediaStreamTrack, RtcConfiguration, RtcIceGatheringState, RtcIceServer, RtcPeerConnection,
    RtcPeerConnectionState, RtcRtpContributingSource, RtcRtpReceiver, RtcRtpSender,
    RtcRtpTransceiver, RtcRtpTransceiverDirection, RtcRtpTransceiverInit, RtcSdpType,
    RtcSessionDescriptionInit, RtcTrackEvent,
};

use crate::document;
use crate::voice_meter::VoiceMeter;

/// How long STUN and TURN servers get before going on without them.
const GATHER_TIMEOUT_MS: u32 = 4_000;
const GATHER_POLL_MS: u32 = 20;
/// In seconds. Avoids clicks when volumes change.
const SMOOTHING: f64 = 0.03;

#[wasm_bindgen(raw_module = "/frames.js")]
extern "C" {
    #[derive(Clone)]
    type FrameWorker;

    #[wasm_bindgen(constructor, catch)]
    fn new(failed: &js_sys::Function) -> Result<FrameWorker, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn attach(
        this: &FrameWorker,
        endpoint: &JsValue,
        sender: bool,
        relayed: bool,
    ) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn install(this: &FrameWorker, sender: bool, id: u32, key: &[u8]) -> Result<(), JsValue>;
    #[wasm_bindgen(method)]
    fn close(this: &FrameWorker);
}

pub enum LinkEvent {
    /// The local offer or answer is ready to send.
    Described(String),
    Connected,
    Failed,
}

/// Dropping it hangs up.
pub struct Link {
    id: u64,
    /// Whether packets name the speaker.
    relayed: bool,
    pc: RtcPeerConnection,
    frames: FrameWorker,
    _on_failure: Closure<dyn Fn()>,
    voices: Rc<RefCell<Vec<Voice>>>,
    outgoing: Rc<RefCell<Outgoing>>,
    _on_track: Closure<dyn Fn(RtcTrackEvent)>,
    _on_state: Closure<dyn Fn(Event)>,
}

/// One incoming stream. The relay sends different people's over time.
struct Voice {
    receiver: RtcRtpReceiver,
    audio: HtmlAudioElement,
    meter: Option<VoiceMeter>,
    /// Plays instead of `audio` where direction matters.
    stereo: Option<[GainNode; 2]>,
}

/// The microphone may open before or after there is a way to send it.
#[derive(Default)]
struct Outgoing {
    sender: Option<RtcRtpSender>,
    track: Option<MediaStreamTrack>,
}

impl Outgoing {
    fn apply(&self) {
        if let Some(sender) = &self.sender {
            // Takes effect without another round of offers.
            let replaced = JsFuture::from(sender.replace_track(self.track.as_ref()));
            spawn_local(async { drop(replaced.await) });
        }
    }
}

impl Link {
    /// `context` analyses voices. If `spatial`, it also plays them.
    pub fn open(
        id: u64,
        call: Call,
        ice_servers: &[IceServer],
        context: Option<&AudioContext>,
        spatial: bool,
        report: impl Fn(LinkEvent) + 'static,
    ) -> Result<Self, JsValue> {
        let relayed = matches!(call, Call::Relay { .. });
        let pc = RtcPeerConnection::new_with_configuration(&configuration(ice_servers))?;
        let voices = Rc::new(RefCell::new(Vec::new()));
        let outgoing = Rc::new(RefCell::new(Outgoing::default()));
        let report = Rc::new(report);
        let on_failure = Closure::<dyn Fn()>::new({
            let report = Rc::clone(&report);
            move || {
                let report = Rc::clone(&report);
                spawn_local(async move { report(LinkEvent::Failed) });
            }
        });
        let frames = FrameWorker::new(on_failure.as_ref().unchecked_ref())?;

        let on_track = Closure::<dyn Fn(RtcTrackEvent)>::new({
            let (voices, context) = (Rc::clone(&voices), context.cloned());
            let (frames, report) = (frames.clone(), Rc::clone(&report));
            move |event: RtcTrackEvent| {
                if frames.attach(&event.receiver(), false, relayed).is_err() {
                    let report = Rc::clone(&report);
                    spawn_local(async move { report(LinkEvent::Failed) });
                    return;
                }
                if let Ok(voice) = Voice::new(&event, context.as_ref(), spatial) {
                    voices.borrow_mut().push(voice);
                }
            }
        });
        pc.set_ontrack(Some(on_track.as_ref().unchecked_ref()));

        let on_state = Closure::<dyn Fn(Event)>::new({
            let (pc, report) = (pc.clone(), Rc::clone(&report));
            move |_| {
                let event = match pc.connection_state() {
                    RtcPeerConnectionState::Connected => LinkEvent::Connected,
                    RtcPeerConnectionState::Failed => LinkEvent::Failed,
                    _ => return,
                };
                // Later, because reporting may drop this very closure.
                let report = Rc::clone(&report);
                spawn_local(async move { report(event) });
            }
        });
        pc.set_onconnectionstatechange(Some(on_state.as_ref().unchecked_ref()));

        let negotiating = negotiate(pc.clone(), call, Rc::clone(&outgoing), frames.clone());
        spawn_local(async move {
            report(match negotiating.await {
                Ok(sdp) => LinkEvent::Described(sdp),
                Err(_) => LinkEvent::Failed,
            });
        });
        Ok(Self {
            id,
            relayed,
            pc,
            frames,
            _on_failure: on_failure,
            voices,
            outgoing,
            _on_track: on_track,
            _on_state: on_state,
        })
    }

    /// Completes this side's offer. The link never connects if it is bad.
    pub fn answer(&self, sdp: String) {
        let pc = self.pc.clone();
        spawn_local(async move { drop(set_remote(&pc, RtcSdpType::Answer, &sdp).await) });
    }

    pub fn install(&self, sender: bool, id: u32, key: &[u8]) -> Result<(), JsValue> {
        self.frames.install(sender, id, key)
    }

    pub fn send_track(&self, track: Option<&MediaStreamTrack>) {
        let mut outgoing = self.outgoing.borrow_mut();
        if outgoing.track.as_ref() != track {
            outgoing.track = track.cloned();
            outgoing.apply();
        }
    }

    /// Whose voices are heard, by number. Call once per tick.
    pub fn speaking(&self) -> BTreeSet<u64> {
        let mut voices = self.voices.borrow_mut();
        let speaking = voices.iter_mut().filter_map(|voice| {
            let speaking = voice.meter.as_mut()?.is_speaking();
            speaking.then(|| self.number(voice)).flatten()
        });
        speaking.collect()
    }

    /// Sets how loud everyone plays. Voices that are not listed are silent.
    pub fn set_gains(&self, gains: &BTreeMap<u64, Gains>) {
        for voice in self.voices.borrow().iter() {
            let gains = self.number(voice).and_then(|it| gains.get(&it));
            voice.set_gains(*gains.unwrap_or(&Gains::SILENT));
        }
    }

    fn number(&self, voice: &Voice) -> Option<u64> {
        if self.relayed {
            Some(voice_number(self.id, voice.named()?))
        } else {
            Some(self.id)
        }
    }
}

impl Voice {
    fn new(
        event: &RtcTrackEvent,
        context: Option<&AudioContext>,
        spatial: bool,
    ) -> Result<Self, JsValue> {
        let stream = MediaStream::new()?;
        stream.add_track(&event.track());
        let audio = HtmlAudioElement::new()?;
        audio.set_autoplay(true);
        let playback = document().get_element_by_id("playback");
        playback
            .ok_or("the page lacks #playback")?
            .append_child(&audio)?;
        audio.set_src_object(Some(&stream));
        let stereo = match context {
            Some(context) if spatial => Some(play_in_stereo(context, &stream)?),
            _ => None,
        };
        // Chromium delivers sound to `stereo` only if an element plays it too.
        audio.set_muted(stereo.is_some());
        Ok(Self {
            stereo,
            receiver: event.receiver(),
            audio,
            meter: VoiceMeter::new(context, &stream),
        })
    }

    fn set_gains(&self, gains: Gains) {
        let Some([left, right]) = &self.stereo else {
            self.audio.set_volume(gains.left.max(gains.right).into());
            return;
        };
        for (node, gain) in [(left, gains.left), (right, gains.right)] {
            let now = node.context().current_time();
            // Fails only for impossible numbers.
            let _ = node.gain().set_target_at_time(gain, now, SMOOTHING);
        }
    }

    /// Whom the latest packet names, if they come from the relay.
    fn named(&self) -> Option<u32> {
        let sources = self.receiver.get_contributing_sources().into_iter();
        let sources = sources.map(|it| it.unchecked_into::<RtcRtpContributingSource>());
        let latest = sources.max_by(|a, b| a.get_timestamp().total_cmp(&b.get_timestamp()));
        latest.map(|source| source.get_source())
    }
}

/// Returns what sets the volume to the left and to the right.
fn play_in_stereo(context: &AudioContext, stream: &MediaStream) -> Result<[GainNode; 2], JsValue> {
    let source = context.create_media_stream_source(stream)?;
    let merger = context.create_channel_merger_with_number_of_inputs(2)?;
    let mut sides = Vec::new();
    for input in 0..2 {
        let side = context.create_gain()?;
        side.set_channel_count(1);
        side.set_channel_count_mode(ChannelCountMode::Explicit);
        side.gain().set_value(0.0);
        source.connect_with_audio_node(&side)?;
        side.connect_with_audio_node_and_output_and_input(&merger, 0, input)?;
        sides.push(side);
    }
    merger.connect_with_audio_node(&context.destination())?;
    sides.try_into().map_err(|_| "two sides".into())
}

impl Drop for Voice {
    fn drop(&mut self) {
        for side in self.stereo.iter().flatten() {
            let _ = side.disconnect();
        }
        self.audio.set_src_object(None);
        self.audio.remove();
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.pc.set_ontrack(None);
        self.pc.set_onconnectionstatechange(None);
        self.pc.close();
        self.frames.close();
    }
}

fn configuration(ice_servers: &[IceServer]) -> RtcConfiguration {
    let servers = ice_servers.iter().map(|server| {
        let entry = RtcIceServer::new();
        let urls = server.urls.iter().map(|url| JsValue::from_str(url));
        entry.set_urls(&urls.collect::<Array>());
        if !server.username.is_empty() {
            entry.set_username(&server.username);
            entry.set_credential(&server.credential);
        }
        entry
    });
    let configuration = RtcConfiguration::new();
    configuration.set_ice_servers(&servers.collect::<Array>());
    configuration
}

/// Returns the local description, with all ICE candidates in it.
async fn negotiate(
    pc: RtcPeerConnection,
    call: Call,
    outgoing: Rc<RefCell<Outgoing>>,
    frames: FrameWorker,
) -> Result<String, JsValue> {
    let both_ways = RtcRtpTransceiverDirection::Sendrecv;
    let add = |direction| {
        let init = RtcRtpTransceiverInit::new();
        init.set_direction(direction);
        pc.add_transceiver_with_str_and_init("audio", &init)
    };
    let (transceiver, description) = match call {
        Call::Relay { voices } => {
            let transceiver = add(RtcRtpTransceiverDirection::Sendonly);
            for _ in 0..voices {
                add(RtcRtpTransceiverDirection::Recvonly);
            }
            (transceiver, pc.create_offer())
        }
        Call::Answer(offer) => {
            set_remote(&pc, RtcSdpType::Offer, &offer).await?;
            let transceiver: RtcRtpTransceiver = pc.get_transceivers().get(0).dyn_into()?;
            transceiver.set_direction(both_ways);
            (transceiver, pc.create_answer())
        }
        Call::Offer => (add(both_ways), pc.create_offer()),
        Call::Shares => return Err("that is for a `ShareLink`".into()),
    };
    let sender = transceiver.sender();
    frames.attach(&sender, true, false)?;
    outgoing.borrow_mut().sender = Some(sender);
    outgoing.borrow().apply();

    let description = JsFuture::from(description).await?.unchecked_into();
    JsFuture::from(pc.set_local_description(&description)).await?;
    for _ in 0..GATHER_TIMEOUT_MS / GATHER_POLL_MS {
        if pc.ice_gathering_state() == RtcIceGatheringState::Complete {
            break;
        }
        TimeoutFuture::new(GATHER_POLL_MS).await;
    }
    let description = pc.local_description().ok_or("no local description")?;
    Ok(description.sdp())
}

async fn set_remote(pc: &RtcPeerConnection, kind: RtcSdpType, sdp: &str) -> Result<(), JsValue> {
    let description = RtcSessionDescriptionInit::new(kind);
    description.set_sdp(sdp);
    JsFuture::from(pc.set_remote_description(&description)).await?;
    Ok(())
}
