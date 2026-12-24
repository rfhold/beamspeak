# Source this to point the ALSA default device at a temporary virtual sink.
# Aborts unless a silent stream is confirmed to land there, so tests never
# reach the real microphone or speakers.

BS_SINK="beamspeak_test_$$"
BS_ALSA_CONF=$(mktemp)
BS_MODULE=$(pactl load-module module-null-sink "sink_name=$BS_SINK" rate=48000 channels=2)
virtual_audio_cleanup() {
    pactl unload-module "$BS_MODULE"
    rm -f "$BS_ALSA_CONF"
}
trap virtual_audio_cleanup EXIT

# Standalone on purpose: including the system config lets it override default.
cat >"$BS_ALSA_CONF" <<CONF
pcm_type.pulse { lib libasound_module_pcm_pulse.so }
ctl_type.pulse { lib libasound_module_ctl_pulse.so }
pcm.default {
    type asym
    playback.pcm { type pulse device "$BS_SINK" }
    capture.pcm { type pulse device "$BS_SINK.monitor" }
}
ctl.default { type pulse }
CONF
export ALSA_CONFIG_PATH="$BS_ALSA_CONF"
# For programs that use libpulse directly, such as Firefox.
export PULSE_SINK="$BS_SINK" PULSE_SOURCE="$BS_SINK.monitor"

virtual_audio_check() {
    local sink_id streams player
    sink_id=$(pactl list short sinks | awk -v s="$BS_SINK" '$2 == s { print $1 }')
    timeout 2 "$@" /dev/zero 2>/dev/null &
    player=$!
    sleep 0.7
    streams=$(pactl list short sink-inputs | awk -v s="$sink_id" '$2 == s' | wc -l)
    kill "$player" 2>/dev/null || true
    wait "$player" 2>/dev/null || true
    if [[ -z "$sink_id" || "$streams" -ne 1 ]]; then
        echo "virtual audio routing not confirmed for $1; refusing to run" >&2
        exit 1
    fi
    sleep 0.3
}
virtual_audio_check aplay -q -D default -f S16_LE -r 48000 -c 2
virtual_audio_check pacat --playback --raw
