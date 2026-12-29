//! The connection to the relay for what people share.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use beamspeak_core::{Frames, IceServer};
use beamspeak_voice::mixer::Mixer;
use rtc::interceptor::{Attribute, Gcc, Interceptor, Packet, Slot, StreamInfo, TaggedPacket};
use rtc::media_stream::MediaStreamTrack;
use rtc::peer_connection::configuration::interceptor_registry::{
    CongestionFeedback, configure_congestion_control, configure_nack, configure_rtcp_reports,
};
use rtc::peer_connection::configuration::media_engine::MIME_TYPE_VP9;
use rtc::rtcp::payload_feedbacks::full_intra_request::FullIntraRequest;
use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use rtc::rtp;
use rtc::rtp_transceiver::RTCRtpTransceiverDirection::{Recvonly, Sendonly};
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use rtc::sansio::Protocol;
use rtc::shared::error::Error;
use tokio::sync::{mpsc, watch};
use webrtc::media_stream::track_local::static_rtp::TrackLocalStaticRTP;
use webrtc::media_stream::track_local::{TrackLocal, TrackLocalEvent};
use webrtc::media_stream::track_remote::TrackRemote;
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionEventHandler, RTCIceGatheringState,
    RTCPeerConnectionState, RTCSessionDescription, Registry,
};
use webrtc::rtp_transceiver::RtpSender;

use super::send::{QUEUE, Sealed, Track};
use super::{Budget, Capture, Clock, Gallery, Place, Received, Reel, rtp as pieces};
use crate::link::{self, LinkEvent};

/// Both as the relay has them.
const PLACES: usize = 2;
const SLOTS: usize = 4;
const TRACKS: usize = 3;
const VP9_PAYLOAD_TYPE: u8 = 98;
/// Any fixed values will do, one for each track that this side sends.
const FIRST_SSRC: u32 = 0x4245_4e00;
/// In bits a second, for everything the user shares.
const START_RATE: f64 = 1_500_000.0;
const MIN_RATE: f64 = 150_000.0;
const MAX_RATE: f64 = 6_000_000.0;

/// What the engine keeps of the connection. Dropping it ends the connection.
pub struct ShareLink {
    pub id: u64,
    answer: mpsc::Sender<String>,
    places: Vec<Arc<Place>>,
    received: Arc<Mutex<Frames>>,
    keyed: watch::Sender<()>,
    gallery: Gallery,
    /// What is being sent in each place, to wake whoever encodes it.
    reels: Arc<Mutex<[Option<Arc<Reel>>; PLACES]>>,
}

type Report = Arc<dyn Fn(LinkEvent) + Send + Sync>;

impl ShareLink {
    pub fn open(
        id: u64,
        ice_servers: Vec<IceServer>,
        mixer: Arc<Mutex<Mixer>>,
        gallery: Gallery,
        report: impl Fn(LinkEvent) + Send + Sync + 'static,
    ) -> Self {
        let (budget, clock) = (Arc::new(Budget::default()), Arc::new(Clock::start()));
        budget.bits.store(START_RATE as u64, Ordering::Relaxed);
        let (places, sealed) = (0..PLACES)
            .map(|index| {
                let (out, sealed) = mpsc::channel(QUEUE);
                let place = Place {
                    index,
                    frames: Mutex::default(),
                    wanted: Default::default(),
                    budget: budget.clone(),
                    clock: clock.clone(),
                    out,
                };
                (Arc::new(place), sealed)
            })
            .unzip::<_, _, Vec<_>, Vec<_>>();
        let (keyed, keyed_receiver) = watch::channel(());
        let (answer, answers) = mpsc::channel(1);
        let received = Arc::<Mutex<Frames>>::default();
        let reels = Arc::default();
        let report: Report = Arc::new(report);
        let connection = Connection {
            received: Received {
                link: id,
                frames: received.clone(),
                keyed: keyed_receiver,
                gallery: gallery.clone(),
                mixer,
            },
            ice_servers,
            budget,
            places: places.clone(),
            sealed,
            reels: Arc::clone(&reels),
            answers,
            report,
        };
        tokio::spawn(connection.run());
        Self {
            id,
            answer,
            places,
            received,
            keyed,
            gallery,
            reels,
        }
    }

    pub fn answer(&self, sdp: String) {
        let _ = self.answer.try_send(sdp);
    }

    /// Sends this in that place, until it is dropped. Calls `ended` if its
    /// source ends it.
    pub fn send(&self, place: usize, capture: &Capture, ended: impl FnOnce() + Send + 'static) {
        self.reels.lock().unwrap()[place] = Some(capture.reel.clone());
        self.places[place].send(capture, self.gallery.clone(), ended);
    }

    /// `place` is `None` for what others share.
    pub fn install(&self, place: Option<usize>, number: u32, key: &[u8]) {
        match place {
            Some(place) => {
                let frames = &self.places[place].frames;
                frames.lock().unwrap().set_sender(number, key);
                wake(&self.reels, place);
            }
            None => {
                self.received.lock().unwrap().set_receiver(number, key);
                self.keyed.send_replace(());
            }
        }
    }
}

fn wake(reels: &Mutex<[Option<Arc<Reel>>; PLACES]>, place: usize) {
    if let Some(reel) = &reels.lock().unwrap()[place] {
        reel.wake();
    }
}

struct Connection {
    received: Received,
    ice_servers: Vec<IceServer>,
    budget: Arc<Budget>,
    places: Vec<Arc<Place>>,
    sealed: Vec<mpsc::Receiver<Sealed>>,
    reels: Arc<Mutex<[Option<Arc<Reel>>; PLACES]>>,
    answers: mpsc::Receiver<String>,
    report: Report,
}

/// A track of the user's, and who sends it.
struct Outlet {
    track: Arc<TrackLocalStaticRTP>,
    sender: Arc<dyn RtpSender>,
    ssrc: u32,
}

impl Connection {
    async fn run(mut self) {
        let result = match self.connect().await {
            Ok((pc, gathered, state)) => {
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

    async fn connect(
        &self,
    ) -> Result<(
        impl PeerConnection + use<>,
        watch::Receiver<RTCIceGatheringState>,
        watch::Receiver<RTCPeerConnectionState>,
    )> {
        let mut engine = MediaEngine::default();
        engine.register_codec(link::opus_parameters(), RtpCodecKind::Audio)?;
        let codec = RTCRtpCodecParameters {
            rtp_codec: vp9(),
            payload_type: VP9_PAYLOAD_TYPE,
        };
        engine.register_codec(codec, RtpCodecKind::Video)?;
        let registry = configure_congestion_control(
            Registry::new(),
            Gcc::new(START_RATE, MIN_RATE, MAX_RATE),
            CongestionFeedback::Twcc,
            &mut engine,
        )?;
        let registry = configure_rtcp_reports(configure_nack(registry, &mut engine));
        let listener = Listener {
            budget: self.budget.clone(),
            read: VecDeque::new(),
            write: VecDeque::new(),
        };
        // After all others, which need to see everything first.
        let registry = registry.with(Slot::from(14_000), listener);

        let (gathering, gathered) = watch::channel(RTCIceGatheringState::New);
        let (connection, state) = watch::channel(RTCPeerConnectionState::New);
        let handler = Handler {
            received: self.received.clone(),
            gathering,
            connection,
        };
        let pc = link::build(engine, registry, &self.ice_servers, Arc::new(handler)).await?;
        Ok((pc, gathered, state))
    }

    async fn talk(
        &mut self,
        pc: &impl PeerConnection,
        mut gathering: watch::Receiver<RTCIceGatheringState>,
        mut state: watch::Receiver<RTCPeerConnectionState>,
    ) -> Result<()> {
        let mut outlets = Vec::new();
        for index in 0..PLACES * TRACKS {
            outlets.push(outlet(pc, index).await?);
        }
        for _ in 0..SLOTS {
            for kind in [RtpCodecKind::Video, RtpCodecKind::Audio] {
                let receive = Some(link::direction(Recvonly));
                pc.add_transceiver_from_kind(kind, receive).await?;
            }
        }
        let offer = pc.create_offer(None).await?;
        let offer = link::describe(pc, offer, &mut gathering).await?;
        (self.report)(LinkEvent::Described(offer));
        let answer = self.answers.recv().await;
        let Some(answer) = answer else { return Ok(()) };
        let answer = RTCSessionDescription::answer(answer)?;
        pc.set_remote_description(answer).await?;

        // They end with the connection, whose tracks they need.
        let mut tasks = tokio::task::JoinSet::new();
        let mut is_connected = false;
        loop {
            tokio::select! {
                answer = self.answers.recv() => if answer.is_none() {
                    return Ok(());
                },
                changed = state.changed() => {
                    changed?;
                    let state = *state.borrow_and_update();
                    match state {
                        RTCPeerConnectionState::Connected if !is_connected => {
                            is_connected = true;
                            for (place, sealed) in self.sealed.drain(..).enumerate() {
                                let outlets: Vec<_> = outlets.drain(..TRACKS).collect();
                                for (size, outlet) in outlets.iter().take(2).enumerate() {
                                    let place = self.places[place].clone();
                                    let reels = self.reels.clone();
                                    let track = outlet.track.clone();
                                    tasks.spawn(async move {
                                        while let Some(event) = track.poll().await {
                                            // The listener lets nothing else through.
                                            if let TrackLocalEvent::OnRtcpPacket(_) = event {
                                                place.wanted[size].store(true, Ordering::Relaxed);
                                                wake(&reels, place.index);
                                            }
                                        }
                                    });
                                }
                                tasks.spawn(send(sealed, writers(outlets).await?));
                            }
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

async fn outlet(pc: &impl PeerConnection, index: usize) -> Result<Outlet> {
    let ssrc = FIRST_SSRC + index as u32;
    let (kind, codec) = match index % TRACKS {
        2 => (RtpCodecKind::Audio, link::opus()),
        _ => (RtpCodecKind::Video, vp9()),
    };
    let encoding = RTCRtpEncodingParameters {
        rtp_coding_parameters: RTCRtpCodingParameters {
            ssrc: Some(ssrc),
            ..Default::default()
        },
        codec,
        ..Default::default()
    };
    let id = format!("share{index}");
    let track = MediaStreamTrack::new("beamspeak".into(), id.clone(), id, kind, vec![encoding]);
    let track = Arc::new(TrackLocalStaticRTP::new(track));
    let send = Some(link::direction(Sendonly));
    let transceiver = pc.add_transceiver_from_track(track.clone(), send).await?;
    let sender = transceiver.sender().await?;
    Ok(Outlet {
        track,
        sender: sender.context("nothing to send with")?,
        ssrc,
    })
}

/// Numbers what goes out on one track.
struct Writer {
    track: Arc<TrackLocalStaticRTP>,
    header: rtp::Header,
    picture: u16,
}

async fn writers(outlets: Vec<Outlet>) -> Result<Vec<Writer>> {
    let mut writers = Vec::new();
    for outlet in outlets {
        let payload_type = link::negotiated_payload_type(&*outlet.sender).await?;
        writers.push(Writer {
            track: outlet.track,
            header: rtp::Header {
                version: 2,
                payload_type,
                ssrc: outlet.ssrc,
                ..Default::default()
            },
            picture: 0,
        });
    }
    Ok(writers)
}

/// Sends the pictures and the sound of one place.
async fn send(mut sealed: mpsc::Receiver<Sealed>, mut writers: Vec<Writer>) {
    while let Some(Sealed {
        track,
        time,
        is_key,
        data,
    }) = sealed.recv().await
    {
        let writer = &mut writers[track as usize];
        writer.header.timestamp = time;
        if track == Track::Sound {
            writer.write(data.into(), false).await;
            continue;
        }
        let mut pieces = pieces::split(&data, writer.picture, is_key).peekable();
        writer.picture = (writer.picture + 1) & 0x7fff;
        while let Some(piece) = pieces.next() {
            writer.write(piece, pieces.peek().is_none()).await;
        }
    }
}

impl Writer {
    async fn write(&mut self, payload: bytes::Bytes, marker: bool) {
        self.header.marker = marker;
        let header = self.header.clone();
        self.header.sequence_number = self.header.sequence_number.wrapping_add(1);
        // Lasting trouble shows up as a state change.
        let _ = self.track.write_rtp(rtp::Packet { header, payload }).await;
    }
}

fn vp9() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: MIME_TYPE_VP9.into(),
        clock_rate: beamspeak_video::CLOCK,
        channels: 0,
        sdp_fmtp_line: "profile-id=0".into(),
        rtcp_feedback: vec![],
    }
}

/// Passes on requests for key frames, and how much the connection can take.
struct Listener {
    budget: Arc<Budget>,
    read: VecDeque<TaggedPacket>,
    write: VecDeque<TaggedPacket>,
}

impl Protocol<TaggedPacket, TaggedPacket, ()> for Listener {
    type Rout = TaggedPacket;
    type Wout = TaggedPacket;
    type Eout = ();
    type Error = Error;
    type Time = Instant;

    fn handle_read(&mut self, mut packet: TaggedPacket) -> Result<(), Error> {
        let rate = Attribute::TargetBitrateChanged {
            bits_per_second: 0.0,
        };
        if let Some(Attribute::TargetBitrateChanged { bits_per_second }) = packet.message.get(&rate)
        {
            let bits = *bits_per_second as u64;
            self.budget.bits.store(bits, Ordering::Relaxed);
        }
        if let Packet::Rtcp(packets) = &mut packet.message.packet {
            packets.retain(|it| {
                let it = it.as_any();
                it.is::<PictureLossIndication>() || it.is::<FullIntraRequest>()
            });
            if packets.is_empty() {
                return Ok(());
            }
            packet.message.add(Attribute::DeliverToApplication);
        }
        self.read.push_back(packet);
        Ok(())
    }

    fn poll_read(&mut self) -> Option<TaggedPacket> {
        self.read.pop_front()
    }

    fn handle_write(&mut self, packet: TaggedPacket) -> Result<(), Error> {
        self.write.push_back(packet);
        Ok(())
    }

    fn poll_write(&mut self) -> Option<TaggedPacket> {
        self.write.pop_front()
    }
}

impl Interceptor for Listener {
    fn bind_local_stream(&mut self, _: &StreamInfo) {}
    fn unbind_local_stream(&mut self, _: &StreamInfo) {}
    fn bind_remote_stream(&mut self, _: &StreamInfo) {}
    fn unbind_remote_stream(&mut self, _: &StreamInfo) {}
}

struct Handler {
    received: Received,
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
        tokio::spawn(self.received.clone().receive(track));
    }
}
