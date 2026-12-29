// What lib.rs needs of libvpx, so that Rust need not know its structures.
#include <stdlib.h>
#include <string.h>

#include "vpx/vp8cx.h"
#include "vpx/vp8dx.h"
#include "vpx/vpx_decoder.h"
#include "vpx/vpx_encoder.h"

typedef struct {
    const uint8_t *planes[3];
    int strides[3];
    int width, height;
} Planes;

typedef struct {
    vpx_codec_ctx_t codec;
    vpx_codec_enc_cfg_t config;
} Encoder;

static int log2_of(int tiles) {
    int bits = 0;
    while ((2 << bits) <= tiles) bits++;
    return bits;
}

void beamspeak_vpx_encoder_free(Encoder *it) {
    vpx_codec_destroy(&it->codec);
    free(it);
}

Encoder *beamspeak_vpx_encoder_new(int width, int height, int kbps, int threads, int is_screen) {
    Encoder *it = calloc(1, sizeof *it);
    if (!it) return NULL;
    vpx_codec_enc_cfg_t *config = &it->config;
    if (vpx_codec_enc_config_default(vpx_codec_vp9_cx(), config, 0)) goto fail;
    config->g_w = width;
    config->g_h = height;
    config->g_timebase.num = 1;
    config->g_timebase.den = 90000;
    config->g_threads = threads;
    config->g_lag_in_frames = 0;
    config->g_error_resilient = 0;
    config->rc_end_usage = VPX_CBR;
    config->rc_target_bitrate = kbps;
    config->rc_min_quantizer = 2;
    config->rc_max_quantizer = is_screen ? 52 : 56;
    config->rc_undershoot_pct = 50;
    config->rc_overshoot_pct = 50;
    config->rc_buf_initial_sz = 500;
    config->rc_buf_optimal_sz = 600;
    config->rc_buf_sz = 1000;
    config->rc_dropframe_thresh = 0;
    // Only when someone needs one.
    config->kf_mode = VPX_KF_DISABLED;
    if (vpx_codec_enc_init(&it->codec, vpx_codec_vp9_cx(), config, 0)) goto fail;
    vpx_codec_control(&it->codec, VP8E_SET_CPUUSED, 8);
    vpx_codec_control(&it->codec, VP9E_SET_ROW_MT, 1);
    // A tile is at least 256 wide.
    int tiles = width / 256 < threads ? width / 256 : threads;
    vpx_codec_control(&it->codec, VP9E_SET_TILE_COLUMNS, log2_of(tiles));
    vpx_codec_control(&it->codec, VP9E_SET_FRAME_PARALLEL_DECODING, 0);
    vpx_codec_control(&it->codec, VP9E_SET_AQ_MODE, 3);
    vpx_codec_control(&it->codec, VP8E_SET_STATIC_THRESHOLD, 1);
    // So that the first one does not take seconds to arrive.
    vpx_codec_control(&it->codec, VP8E_SET_MAX_INTRA_BITRATE_PCT, is_screen ? 900 : 450);
    vpx_codec_control(&it->codec, VP9E_SET_TUNE_CONTENT, is_screen ? VP9E_CONTENT_SCREEN : VP9E_CONTENT_DEFAULT);
    return it;
fail:
    free(it);
    return NULL;
}

int beamspeak_vpx_encoder_rate(Encoder *it, int kbps) {
    it->config.rc_target_bitrate = kbps;
    return vpx_codec_enc_config_set(&it->codec, &it->config);
}

// Gives what lives until the next call.
int beamspeak_vpx_encode(Encoder *it, const Planes *from, int64_t time, uint32_t length, int is_key,
                         const uint8_t **data, size_t *size, int *was_key) {
    vpx_image_t image;
    if (!vpx_img_wrap(&image, VPX_IMG_FMT_I420, from->width, from->height, 1, (uint8_t *)from->planes[0])) return -1;
    for (int i = 0; i < 3; i++) {
        image.planes[i] = (uint8_t *)from->planes[i];
        image.stride[i] = from->strides[i];
    }
    int failed = vpx_codec_encode(&it->codec, &image, time, length, is_key ? VPX_EFLAG_FORCE_KF : 0, VPX_DL_REALTIME);
    if (failed) return failed;
    vpx_codec_iter_t iter = NULL;
    const vpx_codec_cx_pkt_t *packet;
    *size = 0;
    while ((packet = vpx_codec_get_cx_data(&it->codec, &iter))) {
        if (packet->kind != VPX_CODEC_CX_FRAME_PKT) continue;
        *data = packet->data.frame.buf;
        *size = packet->data.frame.sz;
        *was_key = (packet->data.frame.flags & VPX_FRAME_IS_KEY) != 0;
    }
    return 0;
}

void beamspeak_vpx_decoder_free(vpx_codec_ctx_t *it) {
    vpx_codec_destroy(it);
    free(it);
}

vpx_codec_ctx_t *beamspeak_vpx_decoder_new(int threads) {
    vpx_codec_ctx_t *it = calloc(1, sizeof *it);
    if (!it) return NULL;
    vpx_codec_dec_cfg_t config = {.threads = threads};
    if (vpx_codec_dec_init(it, vpx_codec_vp9_dx(), &config, 0)) {
        free(it);
        return NULL;
    }
    vpx_codec_control(it, VP9D_SET_ROW_MT, 1);
    return it;
}

// Gives what lives until the next call. No picture leaves the width at 0.
int beamspeak_vpx_decode(vpx_codec_ctx_t *it, const uint8_t *data, unsigned size, Planes *to) {
    memset(to, 0, sizeof *to);
    int failed = vpx_codec_decode(it, data, size, NULL, 0);
    if (failed) return failed;
    vpx_codec_iter_t iter = NULL;
    const vpx_image_t *image, *last = NULL;
    while ((image = vpx_codec_get_frame(it, &iter))) last = image;
    if (!last) return 0;
    if (last->fmt != VPX_IMG_FMT_I420) return -1;
    for (int i = 0; i < 3; i++) {
        to->planes[i] = last->planes[i];
        to->strides[i] = last->stride[i];
    }
    to->width = last->d_w;
    to->height = last->d_h;
    return 0;
}
