//! A WebRTC voice connection, to the relay or to one other participant.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use beamspeak_core::{Call, Frames, IceServer, voice_number};
use beamspeak_voice::mixer::{Mixer, Packet, Slot};
use beamspeak_voice::{FRAME, SAMPLE_RATE};
use rtc::media::Sample;
use rtc::media_stream::MediaStreamTrack;
use rtc::peer_connection::configuration::interceptor_registry::register_default_interceptors;
use rtc::peer_connection::configuration::media_engine::MIME_TYPE_OPUS;
use rtc::peer_connection::transport::RTCIceServer;
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
    RTCConfigurationBuilder, RTCIceGatheringState, RTCPeerConnectionState, RTCSessionDescription,
    Registry,
};
use webrtc::rtp_transceiver::RtpSender;

/// How long STUN and TURN servers get before going on without them.
const GATHER_TIMEOUT: Duration = Duration::from_secs(4);
const OPUS_PAYLOAD_TYPE: u8 = 111;
/// Any fixed value will do: a link carries one stream each way.
const SSRC: u32 = 0x4245_4d53;

pub enum LinkCommand {
    Answer(String),
    Packet(Vec<u8>),
}

pub enum LinkEvent {
    /// The local offer or answer is ready to send.
    Described(String),
    Connected,
    Failed,
}

pub struct Link {
    pub frames: Arc<Mutex<Frames>>,
    pub id: u64,
    pub call: Call,
    pub ice_servers: Vec<IceServer>,
    /// Receives voices under the number the relay gives them, or else under
    /// this link's id.
    pub mixer: Arc<Mutex<Mixer>>,
    pub commands: mpsc::Receiver<LinkCommand>,
    pub report: Box<dyn Fn(LinkEvent) + Send + Sync>,
}

impl Link {
    /// Runs until it fails or its command channel closes.
    pub async fn run(mut self) {
        let (gathering, gathered) = watch::channel(RTCIceGatheringState::New);
        let (connection, state) = watch::channel(RTCPeerConnectionState::New);
        let handler = Handler {
            frames: self.frames.clone(),
            link: self.id,
            relayed: matches!(self.call, Call::Relay { .. }),
            mixer: Arc::clone(&self.mixer),
            gathering,
            connection,
        };
        let result = match connect(&self.ice_servers, handler).await {
            Ok(pc) => {
                let result = self.talk(&pc, gathered, state).await;
                let _ = pc.close().await;
                result
            }
            Err(err) => Err(err),
        };
        if result.is_err() {
            (self.report)(LinkEvent::Failed);
        }
    }

    async fn talk(
        &mut self,
        pc: &impl PeerConnection,
        mut gathering: watch::Receiver<RTCIceGatheringState>,
        mut state: watch::Receiver<RTCPeerConnectionState>,
    ) -> Result<()> {
        let track = Arc::new(local_track()?);
        let sender = match self.call {
            Call::Relay { voices } => {
                let send = Some(direction(RTCRtpTransceiverDirection::Sendonly));
                let transceiver = pc.add_transceiver_from_track(track.clone(), send);
                let sender = transceiver.await?.sender().await?;
                for _ in 0..voices {
                    let receive = Some(direction(RTCRtpTransceiverDirection::Recvonly));
                    pc.add_transceiver_from_kind(RtpCodecKind::Audio, receive)
                        .await?;
                }
                sender.context("nothing to send with")?
            }
            Call::Offer | Call::Answer(_) => pc.add_track(track.clone()).await?,
            Call::Shares => anyhow::bail!("that is for a `ShareLink`"),
        };

        let description = match &self.call {
            Call::Answer(offer) => {
                let offer = RTCSessionDescription::offer(offer.clone())?;
                pc.set_remote_description(offer).await?;
                pc.create_answer(None).await?
            }
            _ => pc.create_offer(None).await?,
        };
        let description = describe(pc, description, &mut gathering).await?;
        (self.report)(LinkEvent::Described(description));

        let mut payload_type = None;
        loop {
            tokio::select! {
                command = self.commands.recv() => match command {
                    Some(LinkCommand::Answer(sdp)) => {
                        let answer = RTCSessionDescription::answer(sdp)?;
                        pc.set_remote_description(answer).await?;
                    }
                    Some(LinkCommand::Packet(packet)) => {
                        if let Some(payload_type) = payload_type {
                            let sample = Sample {
                                data: packet.into(),
                                duration: FRAME,
                                ..Sample::new(Instant::now())
                            };
                            // Lasting trouble shows up as a state change.
                            let writer = track.sample_writer(SSRC, payload_type);
                            let _ = writer.write_sample(&sample).await;
                        }
                    }
                    None => return Ok(()),
                },
                changed = state.changed() => {
                    changed?;
                    let state = *state.borrow_and_update();
                    match state {
                        RTCPeerConnectionState::Connected if payload_type.is_none() => {
                            payload_type = Some(negotiated_payload_type(&*sender).await?);
                            (self.report)(LinkEvent::Connected);
                        }
                        RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => {
                            bail!("connection failed");
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Settles on this offer or answer, and returns it with the ways to get here.
pub async fn describe(
    pc: &impl PeerConnection,
    description: RTCSessionDescription,
    gathering: &mut watch::Receiver<RTCIceGatheringState>,
) -> Result<String> {
    pc.set_local_description(description).await?;
    let complete = gathering.wait_for(|state| *state == RTCIceGatheringState::Complete);
    let _ = timeout(GATHER_TIMEOUT, complete).await;
    let description = pc.local_description().await.context("no description")?;
    Ok(description.sdp)
}

pub fn direction(direction: RTCRtpTransceiverDirection) -> RTCRtpTransceiverInit {
    RTCRtpTransceiverInit {
        direction,
        streams: vec![],
        send_encodings: vec![],
    }
}

async fn connect(
    ice_servers: &[IceServer],
    handler: Handler,
) -> Result<impl PeerConnection + use<>> {
    let mut engine = MediaEngine::default();
    engine.register_codec(opus_parameters(), RtpCodecKind::Audio)?;
    let registry = register_default_interceptors(Registry::new(), &mut engine)?;
    build(engine, registry, ice_servers, Arc::new(handler)).await
}

pub async fn build(
    engine: MediaEngine,
    registry: Registry,
    ice_servers: &[IceServer],
    handler: Arc<dyn PeerConnectionEventHandler>,
) -> Result<impl PeerConnection + use<>> {
    let ice_servers = ice_servers.iter().map(|server| RTCIceServer {
        urls: server.urls.clone(),
        username: server.username.clone(),
        credential: server.credential.clone(),
    });
    let configuration = RTCConfigurationBuilder::new()
        .with_ice_servers(ice_servers.collect())
        .build();
    let builder = PeerConnectionBuilder::new()
        .with_configuration(configuration)
        .with_media_engine(engine)
        .with_interceptor_registry(registry)
        .with_handler(handler)
        .with_udp_addrs(vec![bind_address()]);
    Ok(builder.build().await?)
}

/// All network interfaces, or only loopback on a machine without a network.
///
/// Never both: WebRTC may pick loopback even when a better route exists, and
/// browsers refuse to talk to it.
fn bind_address() -> &'static str {
    let interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    let online = interfaces.iter().any(|interface| {
        let ip = interface.ip();
        ip.is_ipv4() && !interface.is_loopback() && !interface.is_link_local()
    });
    if online { "0.0.0.0:0" } else { "127.0.0.1:0" }
}

/// RFC 7587 demands that Opus be announced as stereo, even for mono voice.
pub fn opus() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: MIME_TYPE_OPUS.into(),
        clock_rate: SAMPLE_RATE,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
        rtcp_feedback: vec![],
    }
}

pub fn opus_parameters() -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        rtp_codec: opus(),
        payload_type: OPUS_PAYLOAD_TYPE,
    }
}

fn local_track() -> Result<TrackLocalStaticSample> {
    let encoding = RTCRtpEncodingParameters {
        rtp_coding_parameters: RTCRtpCodingParameters {
            ssrc: Some(SSRC),
            ..Default::default()
        },
        codec: opus(),
        ..Default::default()
    };
    let track = MediaStreamTrack::new(
        "beamspeak".into(),
        "voice".into(),
        "voice".into(),
        RtpCodecKind::Audio,
        vec![encoding],
    );
    Ok(TrackLocalStaticSample::new(Instant::now(), track)?)
}

/// The number the two sides settled on for the codec, which may not be ours.
pub async fn negotiated_payload_type(sender: &dyn RtpSender) -> Result<u8> {
    let parameters = sender.get_parameters().await?;
    let codec = parameters.rtp_parameters.codecs.first();
    Ok(codec.context("no common codec")?.payload_type)
}

struct Handler {
    frames: Arc<Mutex<Frames>>,
    link: u64,
    /// Whether packets name the speaker.
    relayed: bool,
    mixer: Arc<Mutex<Mixer>>,
    gathering: watch::Sender<RTCIceGatheringState>,
    connection: watch::Sender<RTCPeerConnectionState>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        self.gathering.send_replace(state);
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        self.connection.send_replace(state);
    }

    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let frames = self.frames.clone();
        let (link, relayed, mixer) = (self.link, self.relayed, Arc::clone(&self.mixer));
        tokio::spawn(async move {
            let start = Instant::now();
            let mut slot = Slot::default();
            while let Some(event) = track.poll().await {
                let TrackRemoteEvent::OnRtpPacket(packet) = event else {
                    continue;
                };
                let header = packet.header;
                let source = match header.csrc.first() {
                    _ if packet.payload.is_empty() => continue,
                    _ if !relayed => link,
                    Some(name) => voice_number(link, *name),
                    None => continue,
                };
                let sequence = header.sequence_number;
                let expected = if relayed { header.csrc[0] } else { 0 };
                let Some(payload) = frames.lock().unwrap().decrypt(expected, &packet.payload)
                else {
                    continue;
                };
                let mut mixer = mixer.lock().unwrap();
                let Some(stream) = slot.stream(source, sequence, &mut mixer) else {
                    continue;
                };
                mixer.push(Packet {
                    source,
                    stream,
                    sequence,
                    timestamp: header.timestamp,
                    arrival: start.elapsed(),
                    payload,
                });
            }
        });
    }
}
