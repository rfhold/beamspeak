use super::*;

const VOICE: u32 = 0x11223344;
const KEY: &[u8] = &[42; 32];
const OPUS: &[u8] = &[0xf8, 0xff, 0xfe];

fn link() -> Frames {
    let mut frames = Frames::new();
    frames.set_sender(VOICE, KEY);
    frames.set_receiver(VOICE, KEY);
    frames
}

#[test]
fn checks_speaker_and_authentication_before_recording() {
    let mut frames = link();
    let packet = frames.encrypt(OPUS).unwrap();
    assert_ne!(packet, OPUS);
    assert_eq!(frames.decrypt(1, &packet), None);
    for i in 0..packet.len() {
        assert_eq!(frames.decrypt(0, &packet[..i]), None);
        let mut damaged = packet.clone();
        damaged[i] ^= 1;
        assert_eq!(frames.decrypt(0, &damaged), None);
    }
    assert_eq!(frames.decrypt(VOICE, &packet).as_deref(), Some(OPUS));
    assert_eq!(frames.decrypt(0, &packet), None);
}

#[test]
fn same_key_keeps_counter_and_window() {
    let mut frames = link();
    let a = frames.encrypt(OPUS).unwrap();
    let b = frames.encrypt(OPUS).unwrap();
    assert_eq!(frames.decrypt(0, &b).as_deref(), Some(OPUS));
    frames.set_sender(VOICE, KEY);
    frames.set_receiver(VOICE, KEY);
    assert_eq!(frames.decrypt(0, &b), None);
    assert_eq!(frames.decrypt(0, &a).as_deref(), Some(OPUS));
    let c = frames.encrypt(OPUS).unwrap();
    assert_eq!(frames.decrypt(0, &c).as_deref(), Some(OPUS));
}

#[test]
fn only_authenticated_frames_advance_the_window() {
    let mut frames = link();
    let early = frames.encrypt(OPUS).unwrap();
    let next = frames.encrypt(OPUS).unwrap();
    for _ in 0..WINDOW {
        frames.encrypt(OPUS).unwrap();
    }
    let mut late = frames.encrypt(OPUS).unwrap();
    *late.last_mut().unwrap() ^= 1;
    assert_eq!(frames.decrypt(0, &late), None);
    assert_eq!(frames.decrypt(0, &early).as_deref(), Some(OPUS));
    *late.last_mut().unwrap() ^= 1;
    assert_eq!(frames.decrypt(0, &late).as_deref(), Some(OPUS));
    assert_eq!(frames.decrypt(0, &next), None);
}

#[test]
fn rotated_and_independent_keys() {
    let mut frames = link();
    let old = frames.encrypt(OPUS).unwrap();
    let delayed = frames.encrypt(OPUS).unwrap();
    frames.set_sender(VOICE, &[9; 32]);
    let new = frames.encrypt(OPUS).unwrap();
    assert_eq!(frames.decrypt(0, &new), None);
    frames.set_receiver(VOICE, &[9; 32]);
    assert_eq!(frames.decrypt(0, &old).as_deref(), Some(OPUS));
    assert_eq!(frames.decrypt(0, &old), None);
    frames.set_sender(1, &[7; 32]);
    let other = frames.encrypt(OPUS).unwrap();
    assert_eq!(frames.decrypt(0, &other), None);
    frames.set_receiver(1, &[7; 32]);
    assert_eq!(frames.decrypt(1, &other).as_deref(), Some(OPUS));
    assert_eq!(frames.decrypt(VOICE, &new).as_deref(), Some(OPUS));
    assert_eq!(frames.decrypt(VOICE, &delayed), None);
}

#[test]
fn revocation_drops_both_keys_during_a_rotation() {
    let mut frames = link();
    let old = frames.encrypt(OPUS).unwrap();
    frames.set_receiver(VOICE, &[8; 32]);
    frames.set_sender(VOICE, &[8; 32]);
    let next = frames.encrypt(OPUS).unwrap();
    frames.set_receiver(VOICE, &[]);
    assert_eq!(frames.decrypt(0, &old), None);
    assert_eq!(frames.decrypt(0, &next), None);
}

#[test]
fn invalid_or_removed_keys_fail_closed() {
    assert_eq!(Frames::new().encrypt(OPUS), None);
    for secret in [&[][..], &[1; 31], &[1; 33]] {
        let mut frames = link();
        let packet = frames.encrypt(OPUS).unwrap();
        frames.set_sender(VOICE, secret);
        frames.set_receiver(VOICE, secret);
        assert_eq!(frames.encrypt(OPUS), None);
        assert_eq!(frames.decrypt(0, &packet), None);
    }
    let mut frames = link();
    frames.set_sender(0, KEY);
    frames.set_receiver(0, KEY);
    assert_eq!(frames.encrypt(OPUS), None);
    assert!(!frames.receivers.contains_key(&0));
}

#[test]
fn malformed_headers_are_rejected() {
    let mut frames = link();
    frames.set_receiver(1, KEY);
    for header in 0..=255 {
        let mut packet = [1; 40];
        packet[0] = header;
        for n in 0..=packet.len() {
            assert_eq!(frames.decrypt(0, &packet[..n]), None);
        }
    }
}
