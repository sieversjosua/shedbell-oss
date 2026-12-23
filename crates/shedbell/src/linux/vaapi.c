// Low-latency H.264 on the GPU: surfaces the compositor renders into (shared as DMA-BUFs), a GPU
// crop/scale/colour conversion, and an encoder whose quantizer the caller picks frame by frame.
// Nothing is queued: sb_va_encode returns the finished frame. See vaapi.rs for the Rust side.

#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <va/va.h>
#include <va/va_drm.h>
#include <va/va_drmcommon.h>
#include <va/va_enc_h264.h>
#include <va/va_vpp.h>

#define RECON 2
#define FOURCC_XR24 0x34325258u

typedef struct {
    int fd;
    uint32_t offset, pitch;
    uint64_t modifier;
    uint32_t planes; // fd/offset/pitch describe plane 0; more than one plane isn't used
} sb_va_buffer;

typedef struct {
    int drm;
    VADisplay dpy;
    VAConfigID vpp_config, enc_config;
    VAContextID vpp, enc;
    VASurfaceID nv12, recon[RECON];
    VABufferID coded;
    int width, height, mb_w, mb_h, fps, level;
    uint32_t packed, slices;
    unsigned frame_num, idr_id, at;
    uint8_t *out;
    size_t out_len, out_cap;
    char error[256];
} sb_va;

static int fail(sb_va *e, const char *what, VAStatus s) {
    snprintf(e->error, sizeof e->error, "%s: %s", what, s ? vaErrorStr(s) : "unsupported");
    return -1;
}

static void quiet(void *ctx, const char *msg) { (void)ctx; (void)msg; }

const char *sb_va_error(sb_va *e) { return e->error; }

const char *sb_va_vendor(sb_va *e) {
    const char *name = vaQueryVendorString(e->dpy);
    return name ? name : "";
}

// ---- bit writer -----------------------------------------------------------------------------

typedef struct { uint8_t b[256]; unsigned bits; } bw;

static void put(bw *w, unsigned n, uint32_t v) {
    while (n--) {
        if ((v >> n) & 1) w->b[w->bits / 8] |= 0x80 >> (w->bits % 8);
        w->bits++;
    }
}
static void ue(bw *w, uint32_t v) {
    unsigned n = 0;
    v++;
    while (v >> (n + 1)) n++;
    put(w, n, 0);
    put(w, n + 1, v);
}
static void se(bw *w, int v) { ue(w, v > 0 ? 2 * v - 1 : -2 * v); }
static void trail(bw *w) { put(w, 1, 1); while (w->bits % 8) put(w, 1, 0); }
static void start(bw *w, unsigned ref, unsigned type) {
    memset(w, 0, sizeof *w);
    put(w, 32, 1);
    put(w, 1, 0); put(w, 2, ref); put(w, 5, type);
}

static void write_sps(sb_va *e, bw *w) {
    start(w, 3, 7);
    put(w, 8, 100); // High
    put(w, 8, 0);
    put(w, 8, e->level);
    ue(w, 0);
    ue(w, 1); ue(w, 0); ue(w, 0); put(w, 1, 0); put(w, 1, 0); // 4:2:0, 8 bit
    ue(w, 4); // log2_max_frame_num - 4
    ue(w, 2); // output order is decoding order
    ue(w, 1); // one reference frame
    put(w, 1, 0);
    ue(w, e->mb_w - 1);
    ue(w, e->mb_h - 1);
    put(w, 1, 1); // frames only
    put(w, 1, 1); // direct_8x8_inference
    int right = e->mb_w * 16 - e->width, bottom = e->mb_h * 16 - e->height;
    put(w, 1, right || bottom);
    if (right || bottom) { ue(w, 0); ue(w, right / 2); ue(w, 0); ue(w, bottom / 2); }
    put(w, 1, 1); // VUI
    put(w, 1, 0); put(w, 1, 0);
    put(w, 1, 1); put(w, 3, 5); put(w, 1, 0); put(w, 1, 1); put(w, 8, 1); put(w, 8, 1); put(w, 8, 1); // BT.709
    put(w, 1, 0);
    put(w, 1, 1); put(w, 32, 1); put(w, 32, 2 * e->fps); put(w, 1, 0);
    put(w, 1, 0); put(w, 1, 0); put(w, 1, 0);
    // Nothing is reordered: decoders may show each frame at once instead of holding some back.
    put(w, 1, 1); put(w, 1, 1); ue(w, 0); ue(w, 0); ue(w, 16); ue(w, 16); ue(w, 0); ue(w, 1);
    trail(w);
}

static void write_pps(bw *w) {
    start(w, 3, 8);
    ue(w, 0); ue(w, 0);
    put(w, 1, 1); // CABAC
    put(w, 1, 0);
    ue(w, 0); ue(w, 0); ue(w, 0);
    put(w, 1, 0); put(w, 2, 0);
    se(w, 0); se(w, 0); se(w, 0); // QP 26 plus the slice's delta
    put(w, 1, 1); put(w, 1, 0); put(w, 1, 0); // deblocking control present
    put(w, 1, 1); // 8x8 transform
    put(w, 1, 0);
    se(w, 0);
    trail(w);
}

static void write_slice(sb_va *e, bw *w, int idr, int qp) {
    start(w, 3, idr ? 5 : 1);
    ue(w, 0);
    ue(w, idr ? 7 : 5);
    ue(w, 0);
    put(w, 8, e->frame_num);
    if (idr) ue(w, e->idr_id);
    if (!idr) { put(w, 1, 0); put(w, 1, 0); }
    if (idr) { put(w, 1, 0); put(w, 1, 0); } else put(w, 1, 0);
    if (!idr) ue(w, 0); // cabac_init_idc
    se(w, qp - 26);
    ue(w, 0); se(w, 0); se(w, 0);
}

// ---- setup ----------------------------------------------------------------------------------

sb_va *sb_va_open(const char *node) {
    sb_va *e = calloc(1, sizeof *e);
    if (!e) return NULL;
    e->vpp_config = e->enc_config = e->vpp = e->enc = e->nv12 = e->coded = VA_INVALID_ID;
    for (int i = 0; i < RECON; i++) e->recon[i] = VA_INVALID_ID;
    e->drm = open(node, O_RDWR | O_CLOEXEC);
    if (e->drm < 0) { fail(e, node, 0); return e; }
    e->dpy = vaGetDisplayDRM(e->drm);
    vaSetInfoCallback(e->dpy, quiet, NULL);
    int major, minor;
    VAStatus s = vaInitialize(e->dpy, &major, &minor);
    if (s) { e->dpy = NULL; fail(e, "vaInitialize", s); }
    return e;
}

static void close_encoder(sb_va *e) {
    if (e->coded != VA_INVALID_ID) vaDestroyBuffer(e->dpy, e->coded);
    if (e->enc != VA_INVALID_ID) vaDestroyContext(e->dpy, e->enc);
    if (e->vpp != VA_INVALID_ID) vaDestroyContext(e->dpy, e->vpp);
    if (e->nv12 != VA_INVALID_ID) vaDestroySurfaces(e->dpy, &e->nv12, 1);
    if (e->recon[0] != VA_INVALID_ID) vaDestroySurfaces(e->dpy, e->recon, RECON);
    if (e->enc_config != VA_INVALID_ID) vaDestroyConfig(e->dpy, e->enc_config);
    if (e->vpp_config != VA_INVALID_ID) vaDestroyConfig(e->dpy, e->vpp_config);
    e->vpp_config = e->enc_config = e->vpp = e->enc = e->nv12 = e->coded = VA_INVALID_ID;
    for (int i = 0; i < RECON; i++) e->recon[i] = VA_INVALID_ID;
}

void sb_va_close(sb_va *e) {
    if (e->dpy) { close_encoder(e); vaTerminate(e->dpy); }
    if (e->drm >= 0) close(e->drm);
    free(e->out);
    free(e);
}

// A surface the compositor can render into, with one of `mods`.
int sb_va_surface(sb_va *e, int w, int h, const uint64_t *mods, unsigned n, uint32_t *id, sb_va_buffer *out) {
    VADRMFormatModifierList list = { .num_modifiers = n, .modifiers = (uint64_t *)mods };
    VASurfaceAttrib a[3] = {
        { VASurfaceAttribPixelFormat, VA_SURFACE_ATTRIB_SETTABLE, { VAGenericValueTypeInteger, { .i = VA_FOURCC_BGRX } } },
        { VASurfaceAttribUsageHint, VA_SURFACE_ATTRIB_SETTABLE,
          { VAGenericValueTypeInteger, { .i = VA_SURFACE_ATTRIB_USAGE_HINT_EXPORT | VA_SURFACE_ATTRIB_USAGE_HINT_VPP_READ } } },
        { VASurfaceAttribDRMFormatModifiers, VA_SURFACE_ATTRIB_SETTABLE, { VAGenericValueTypePointer, { .p = &list } } },
    };
    VASurfaceID surface;
    VAStatus s = vaCreateSurfaces(e->dpy, VA_RT_FORMAT_RGB32, w, h, &surface, 1, a, n ? 3 : 2);
    if (s) return fail(e, "vaCreateSurfaces (capture)", s);
    VADRMPRIMESurfaceDescriptor d;
    s = vaExportSurfaceHandle(e->dpy, surface, VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2,
                              VA_EXPORT_SURFACE_READ_WRITE | VA_EXPORT_SURFACE_COMPOSED_LAYERS, &d);
    if (s) { vaDestroySurfaces(e->dpy, &surface, 1); return fail(e, "vaExportSurfaceHandle", s); }
    for (unsigned i = 1; i < d.num_objects; i++) close(d.objects[i].fd);
    *id = surface;
    out->fd = d.objects[0].fd;
    out->offset = d.layers[0].offset[0];
    out->pitch = d.layers[0].pitch[0];
    out->modifier = d.objects[0].drm_format_modifier;
    out->planes = d.layers[0].num_planes;
    return 0;
}

void sb_va_free_surface(sb_va *e, uint32_t id) { vaDestroySurfaces(e->dpy, &id, 1); }

int sb_va_configure(sb_va *e, int w, int h, int fps) {
    close_encoder(e);
    e->width = w; e->height = h; e->fps = fps;
    e->mb_w = (w + 15) / 16; e->mb_h = (h + 15) / 16;
    int mbs = e->mb_w * e->mb_h;
    long rate = (long)mbs * fps;
    e->level = mbs <= 8704 && rate <= 522240 ? 42 : mbs <= 36864 && rate <= 983040 ? 51 : mbs <= 36864 && rate <= 2073600 ? 52 : 62;
    e->frame_num = e->idr_id = e->at = 0;

    VAStatus s = vaCreateConfig(e->dpy, VAProfileNone, VAEntrypointVideoProc, NULL, 0, &e->vpp_config);
    if (s) return fail(e, "video processing", s);
    VAConfigAttrib want[] = { { VAConfigAttribRTFormat, 0 }, { VAConfigAttribRateControl, 0 }, { VAConfigAttribEncPackedHeaders, 0 } };
    VAEntrypoint entry = VAEntrypointEncSlice;
    s = vaGetConfigAttributes(e->dpy, VAProfileH264High, entry, want, 3);
    if (s || !(want[0].value & VA_RT_FORMAT_YUV420) || want[0].value == VA_ATTRIB_NOT_SUPPORTED) {
        entry = VAEntrypointEncSliceLP;
        s = vaGetConfigAttributes(e->dpy, VAProfileH264High, entry, want, 3);
    }
    if (s) return fail(e, "H.264 High encoder", s);
    if (want[1].value == VA_ATTRIB_NOT_SUPPORTED || !(want[1].value & VA_RC_CQP)) return fail(e, "constant quantizer", 0);
    e->packed = want[2].value == VA_ATTRIB_NOT_SUPPORTED ? 0 : want[2].value;
    if (!(e->packed & VA_ENC_PACKED_HEADER_SEQUENCE)) return fail(e, "packed headers", 0);
    VAConfigAttrib use[] = { { VAConfigAttribRTFormat, VA_RT_FORMAT_YUV420 }, { VAConfigAttribRateControl, VA_RC_CQP },
                             { VAConfigAttribEncPackedHeaders, e->packed & (VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_PICTURE | VA_ENC_PACKED_HEADER_SLICE) } };
    s = vaCreateConfig(e->dpy, VAProfileH264High, entry, use, 3, &e->enc_config);
    if (s) return fail(e, "encoder config", s);
    VASurfaceAttrib nv12 = { VASurfaceAttribPixelFormat, VA_SURFACE_ATTRIB_SETTABLE, { VAGenericValueTypeInteger, { .i = VA_FOURCC_NV12 } } };
    int aw = e->mb_w * 16, ah = e->mb_h * 16;
    if ((s = vaCreateSurfaces(e->dpy, VA_RT_FORMAT_YUV420, aw, ah, &e->nv12, 1, &nv12, 1))) return fail(e, "input surface", s);
    if ((s = vaCreateSurfaces(e->dpy, VA_RT_FORMAT_YUV420, aw, ah, e->recon, RECON, &nv12, 1))) return fail(e, "reference surfaces", s);
    if ((s = vaCreateContext(e->dpy, e->vpp_config, aw, ah, VA_PROGRESSIVE, &e->nv12, 1, &e->vpp))) return fail(e, "processing context", s);
    if ((s = vaCreateContext(e->dpy, e->enc_config, aw, ah, VA_PROGRESSIVE, e->recon, RECON, &e->enc))) return fail(e, "encoder context", s);
    s = vaCreateBuffer(e->dpy, e->enc, VAEncCodedBufferType, (unsigned)(aw * ah * 3 / 2 + 65536), 1, NULL, &e->coded);
    if (s) return fail(e, "output buffer", s);
    return 0;
}

// ---- encoding -------------------------------------------------------------------------------

typedef struct { VABufferID id[16]; unsigned n; VAStatus s; } bufs;

static void add(sb_va *e, bufs *b, VABufferType type, unsigned size, void *data) {
    if (b->s) return;
    b->s = vaCreateBuffer(e->dpy, e->enc, type, size, 1, data, &b->id[b->n]);
    if (!b->s) b->n++;
}
static void add_packed(sb_va *e, bufs *b, uint32_t type, bw *w) {
    VAEncPackedHeaderParameterBuffer p = { .type = type, .bit_length = w->bits, .has_emulation_bytes = 0 };
    add(e, b, VAEncPackedHeaderParameterBufferType, sizeof p, &p);
    add(e, b, VAEncPackedHeaderDataBufferType, (w->bits + 7) / 8, w->b);
}

static int convert(sb_va *e, uint32_t surface, const int16_t crop[4]) {
    VARectangle in = { crop[0], crop[1], (uint16_t)crop[2], (uint16_t)crop[3] };
    VARectangle to = { 0, 0, (uint16_t)e->width, (uint16_t)e->height };
    VAProcPipelineParameterBuffer p = {
        .surface = surface,
        .surface_region = &in,
        .output_region = &to,
        .surface_color_standard = VAProcColorStandardSRGB,
        .output_color_standard = VAProcColorStandardBT709,
        .output_background_color = 0xff000000,
        .filter_flags = in.width == to.width && in.height == to.height ? VA_FILTER_SCALING_FAST : VA_FILTER_SCALING_HQ,
        .input_color_properties = { .color_range = VA_SOURCE_RANGE_FULL },
        .output_color_properties = { .color_range = VA_SOURCE_RANGE_REDUCED },
    };
    VABufferID b;
    VAStatus s = vaCreateBuffer(e->dpy, e->vpp, VAProcPipelineParameterBufferType, sizeof p, 1, &p, &b);
    if (s) return fail(e, "processing parameters", s);
    if (!(s = vaBeginPicture(e->dpy, e->vpp, e->nv12))) {
        s = vaRenderPicture(e->dpy, e->vpp, &b, 1);
        VAStatus end = vaEndPicture(e->dpy, e->vpp);
        if (!s) s = end;
    }
    vaDestroyBuffer(e->dpy, b);
    return s ? fail(e, "colour conversion", s) : 0;
}

// Takes the last frame back: the next one is made from the same reference with the same number.
void sb_va_undo(sb_va *e) {
    e->frame_num = (e->frame_num - 1) & 0xff;
    e->at--;
}

// Encodes `crop` of `surface` (pixels) at `qp`. With surface 0 the previous picture is encoded
// again, which sharpens it. The frame stays valid until the next call.
int sb_va_encode(sb_va *e, uint32_t surface, const int16_t crop[4], int qp, int idr, const uint8_t **data, size_t *len) {
    if (surface != VA_INVALID_ID && convert(e, surface, crop)) return -1;
    if (idr) { e->frame_num = 0; e->idr_id = (e->idr_id + 1) & 0xff; }
    VASurfaceID now = e->recon[e->at % RECON], before = e->recon[(e->at + 1) % RECON];
    bufs b = { .n = 0, .s = 0 };
    bw w;
    if (idr) {
        VAEncSequenceParameterBufferH264 sps = {
            .seq_parameter_set_id = 0, .level_idc = e->level, .intra_period = 0x7fffffff, .intra_idr_period = 0x7fffffff,
            .ip_period = 1, .bits_per_second = 0, .max_num_ref_frames = 1,
            .picture_width_in_mbs = e->mb_w, .picture_height_in_mbs = e->mb_h,
            .frame_cropping_flag = e->mb_w * 16 != e->width || e->mb_h * 16 != e->height,
            .frame_crop_right_offset = (e->mb_w * 16 - e->width) / 2, .frame_crop_bottom_offset = (e->mb_h * 16 - e->height) / 2,
            .vui_parameters_present_flag = 1, .num_units_in_tick = 1, .time_scale = 2 * e->fps,
        };
        sps.seq_fields.bits.chroma_format_idc = 1;
        sps.seq_fields.bits.frame_mbs_only_flag = 1;
        sps.seq_fields.bits.direct_8x8_inference_flag = 1;
        sps.seq_fields.bits.log2_max_frame_num_minus4 = 4;
        sps.seq_fields.bits.pic_order_cnt_type = 2;
        sps.vui_fields.bits.timing_info_present_flag = 1;
        sps.vui_fields.bits.bitstream_restriction_flag = 1;
        add(e, &b, VAEncSequenceParameterBufferType, sizeof sps, &sps);
        write_sps(e, &w);
        add_packed(e, &b, VAEncPackedHeaderSequence, &w);
    }
    VAEncPictureParameterBufferH264 pic = {
        .CurrPic = { .picture_id = now, .frame_idx = e->frame_num, .flags = VA_PICTURE_H264_SHORT_TERM_REFERENCE,
                     .TopFieldOrderCnt = 2 * e->frame_num, .BottomFieldOrderCnt = 2 * e->frame_num },
        .coded_buf = e->coded, .frame_num = e->frame_num, .pic_init_qp = 26,
    };
    for (int i = 0; i < 16; i++) pic.ReferenceFrames[i] = (VAPictureH264){ .picture_id = VA_INVALID_ID, .flags = VA_PICTURE_H264_INVALID };
    unsigned last = (e->frame_num - 1) & 0xff;
    if (!idr) pic.ReferenceFrames[0] = (VAPictureH264){ .picture_id = before, .frame_idx = last, .flags = VA_PICTURE_H264_SHORT_TERM_REFERENCE,
                                                       .TopFieldOrderCnt = 2 * last, .BottomFieldOrderCnt = 2 * last };
    pic.pic_fields.bits.idr_pic_flag = idr;
    pic.pic_fields.bits.reference_pic_flag = 1;
    pic.pic_fields.bits.entropy_coding_mode_flag = 1;
    pic.pic_fields.bits.transform_8x8_mode_flag = 1;
    pic.pic_fields.bits.deblocking_filter_control_present_flag = 1;
    add(e, &b, VAEncPictureParameterBufferType, sizeof pic, &pic);
    if (idr && (e->packed & VA_ENC_PACKED_HEADER_PICTURE)) {
        write_pps(&w);
        add_packed(e, &b, VAEncPackedHeaderPicture, &w);
    }
    VAEncSliceParameterBufferH264 slice = {
        .num_macroblocks = e->mb_w * e->mb_h, .macroblock_info = VA_INVALID_ID, .slice_type = idr ? 2 : 0,
        .idr_pic_id = e->idr_id, .slice_qp_delta = qp - 26, .num_ref_idx_l0_active_minus1 = 0,
    };
    for (int i = 0; i < 32; i++) slice.RefPicList0[i] = slice.RefPicList1[i] = (VAPictureH264){ .picture_id = VA_INVALID_ID, .flags = VA_PICTURE_H264_INVALID };
    if (!idr) slice.RefPicList0[0] = pic.ReferenceFrames[0];
    if (e->packed & VA_ENC_PACKED_HEADER_SLICE) {
        write_slice(e, &w, idr, qp);
        add_packed(e, &b, VAEncPackedHeaderSlice, &w);
    }
    add(e, &b, VAEncSliceParameterBufferType, sizeof slice, &slice);

    VAStatus s = b.s;
    if (!s && !(s = vaBeginPicture(e->dpy, e->enc, e->nv12))) {
        s = vaRenderPicture(e->dpy, e->enc, b.id, b.n);
        VAStatus end = vaEndPicture(e->dpy, e->enc);
        if (!s) s = end;
    }
    for (unsigned i = 0; i < b.n; i++) vaDestroyBuffer(e->dpy, b.id[i]);
    if (s) return fail(e, "encode", s);
    if ((s = vaSyncBuffer(e->dpy, e->coded, 2000000000ull)) == VA_STATUS_ERROR_UNIMPLEMENTED) s = vaSyncSurface(e->dpy, e->nv12);
    if (s) return fail(e, "waiting for the encoder", s);
    VACodedBufferSegment *seg;
    if ((s = vaMapBuffer(e->dpy, e->coded, (void **)&seg))) return fail(e, "reading the frame", s);
    e->out_len = 0;
    int bad = 0;
    for (; seg; seg = seg->next) {
        if (seg->status & VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK) bad = 1;
        if (e->out_len + seg->size > e->out_cap) {
            size_t cap = (e->out_len + seg->size) * 2;
            uint8_t *grown = realloc(e->out, cap);
            if (!grown) { bad = 1; break; }
            e->out = grown; e->out_cap = cap;
        }
        memcpy(e->out + e->out_len, seg->buf, seg->size);
        e->out_len += seg->size;
    }
    vaUnmapBuffer(e->dpy, e->coded);
    if (bad || !e->out_len) return fail(e, "encoded frame", 0);
    e->frame_num = (e->frame_num + 1) & 0xff;
    e->at++;
    *data = e->out;
    *len = e->out_len;
    return 0;
}
