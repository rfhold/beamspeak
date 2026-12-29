//! What others share, on its way from the relay.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use beamspeak_core::{Frames, voice_number};
use beamspeak_video::{Decoder, Picture};
use beamspeak_voice::mixer::{self, Mixer, Slot};
use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use rtc::rtp::Packet;
use rtc::rtp_transceiver::rtp_sender::RtpCodecKind;
use tokio::sync::watch;
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};

use super::rtp::{Joiner, Whole};
use super::{Gallery, Image};

/// Between requests for a whole picture.
const PATIENCE: Duration = Duration::from_millis(500);
/// How long a missing packet may take. The relay is asked for it.
const LATE: Duration = Duration::from_millis(300);
/// Pictures that wait for the decoder.
const QUEUE: usize = 8;

/// What all tracks from others share.
#[derive(Clone)]
pub struct Received {
    pub link: u64,
    pub frames: Arc<Mutex<Frames>>,
    /// Changes when there is another key.
    pub keyed: watch::Receiver<()>,
    pub gallery: Gallery,
    pub mixer: Arc<Mutex<Mixer>>,
}

impl Received {
    pub async fn receive(self, track: Arc<dyn TrackRemote>) {
        match track.kind().await {
            RtpCodecKind::Video => self.watch(track).await,
            _ => self.listen(track).await,
        }
    }

    async fn watch(mut self, track: Arc<dyn TrackRemote>) {
        let broken = Arc::new(AtomicBool::new(false));
        let (decoder, pictures) = sync_channel(QUEUE);
        let screen = Screen {
            pictures,
            broken: broken.clone(),
            gallery: self.gallery.clone(),
        };
        let thread = std::thread::Builder::new().name("beamspeak-watch".into());
        if thread.spawn(move || screen.run()).is_err() {
            return;
        }
        let mut joiner = Joiner::default();
        let mut source = None;
        let mut is_incomplete = false;
        let mut whole_since = Instant::now();
        let mut asked: Option<Instant> = None;
        loop {
            tokio::select! {
                event = track.poll() => match event {
                    Some(TrackRemoteEvent::OnRtpPacket(packet)) => {
                        source = Some(packet.header.ssrc);
                        joiner.add(&packet);
                    }
                    Some(_) => continue,
                    None => return,
                },
                changed = self.keyed.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    asked = None;
                }
            }
            while let Some(whole) = joiner.take() {
                whole_since = Instant::now();
                is_incomplete |= broken.swap(false, Ordering::Relaxed);
                is_incomplete = !self.decode(whole, is_incomplete, &decoder);
            }
            if !joiner.is_waiting() {
                whole_since = Instant::now();
            }
            let is_stuck = is_incomplete || whole_since.elapsed() > LATE;
            if is_stuck
                && let Some(media_ssrc) = source
                && asked.is_none_or(|it| it.elapsed() > PATIENCE)
            {
                asked = Some(Instant::now());
                let request = PictureLossIndication {
                    sender_ssrc: 0,
                    media_ssrc,
                };
                let _ = track.write_rtcp(vec![Box::new(request)]).await;
            }
        }
    }

    /// Returns whether those that build on this one can be shown.
    fn decode(&self, whole: Whole, is_incomplete: bool, decoder: &SyncSender<Whole>) -> bool {
        let data = self
            .frames
            .lock()
            .unwrap()
            .decrypt(whole.video, &whole.data);
        match data {
            Some(data) if whole.is_key || !is_incomplete => {
                decoder.try_send(Whole { data, ..whole }).is_ok()
            }
            _ => false,
        }
    }

    async fn listen(self, track: Arc<dyn TrackRemote>) {
        let start = Instant::now();
        let mut slot = Slot::default();
        while let Some(event) = track.poll().await {
            if let TrackRemoteEvent::OnRtpPacket(packet) = event {
                self.play(packet, &mut slot, start.elapsed());
            }
        }
    }

    fn play(&self, packet: Packet, slot: &mut Slot, arrival: Duration) -> Option<()> {
        let header = packet.header;
        let video = *header.csrc.first()?;
        let payload = self
            .frames
            .lock()
            .unwrap()
            .decrypt(video, &packet.payload)?;
        let source = voice_number(self.link, video);
        let sequence = header.sequence_number;
        let mut mixer = self.mixer.lock().unwrap();
        let stream = slot.stream(source, sequence, &mut mixer)?;
        mixer.push(mixer::Packet {
            source,
            stream,
            sequence,
            timestamp: header.timestamp,
            arrival,
            payload,
        });
        Some(())
    }
}

/// Decodes the pictures of one track, on a thread of its own.
struct Screen {
    pictures: Receiver<Whole>,
    /// Tells that a key frame is needed.
    broken: Arc<AtomicBool>,
    gallery: Gallery,
}

impl Screen {
    fn run(self) {
        let Ok(mut decoder) = Decoder::new() else {
            return;
        };
        let mut picture = Picture::default();
        let mut next = self.pictures.recv().ok();
        while let Some(whole) = next {
            let decoded = decoder.decode(&whole.data, &mut picture);
            if decoded.is_err() {
                self.broken.store(true, Ordering::Relaxed);
            }
            let waiting = self.pictures.try_recv().ok();
            // Whoever is slow only sees the newest.
            if waiting.is_none() && matches!(decoded, Ok(true)) {
                let image = Arc::new(Image::from(&picture));
                self.gallery.send_modify(|pictures| {
                    pictures.others.insert(whole.video, image);
                });
            }
            next = waiting.or_else(|| self.pictures.recv().ok());
        }
    }
}
