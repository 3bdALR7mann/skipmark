/* The only C of the engine: a thin layer over the FFmpeg libraries, Chromaprint and libjpeg-turbo.
 *
 * What `ffmpeg -ss S -t L -i file -vf ...` does is done here in the same order and with the same libraries (7.1), so pictures and sound
 * are the same to the last bit. Where recordings with jumps are concerned the program itself decides, and its versions differ: here it
 * is 5.1, which most media servers came with when the detectors were made. A file is read through callbacks: how the disk is used is
 * decided in Rust. Nothing here is shared between threads except what is only read after sm_open(). */
#include <errno.h>
#include <pthread.h>
#include <setjmp.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

#include <chromaprint.h>
#include <jpeglib.h>
#include <libavcodec/avcodec.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavformat/avformat.h>
#include <libavutil/avstring.h>
#include <libavutil/channel_layout.h>
#include <libavutil/display.h>
#include <libavutil/fifo.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/intreadwrite.h>
#include <libavutil/mathematics.h>
#include <libavutil/opt.h>
#include <libavutil/pixdesc.h>
#include <libavutil/time.h>

#define EXPORT __attribute__((visibility("default")))

/* ------------------------------------------------------------------------------------------------ messages */

/* The error lines of the libraries, in the words of ffmpeg and ffprobe. Kept only for the thread that asks for them. */
static _Thread_local struct {
    char *text;
    size_t size, used;
    int prefix, again;                                            /* again: so often the last line came once more */
    char last[1024];
} heard;

/* So often the libraries reported an error on this thread. */
static _Thread_local unsigned complaints;
static void upset(void *from, const char *format);
static void gap(void *from, int number, int before);

/* The end is what counts: when there is no room the beginning goes. */
static void note(const char *line)
{
    size_t n = strlen(line), more = heard.used + n + 1;
    if (more > heard.size) {
        size_t gone = more - heard.size < heard.used ? more - heard.size : heard.used;
        memmove(heard.text, heard.text + gone, heard.used - gone);
        heard.used -= gone;
    }
    if (n > heard.size - 1)
        n = heard.size - 1;
    memcpy(heard.text + heard.used, line, n);
    heard.used += n;
    heard.text[heard.used] = 0;
}

static void note_again(void)
{
    char line[64];
    if (heard.again)
        snprintf(line, sizeof(line), "    Last message repeated %d times\n", heard.again), note(line);
    heard.again = 0;
}

static void hear(void *from, int level, const char *format, va_list values)
{
    char line[1024];
    if (level == AV_LOG_DEBUG && !strcmp(format, "Frame num gap %d %d\n")) {
        const int number = va_arg(values, int);
        gap(from, number, va_arg(values, int));
    }
    if (level > AV_LOG_ERROR)
        return;
    complaints++;
    upset(from, format);
    if (!heard.text)
        return;
    av_log_format_line2(from, level, format, values, line, sizeof(line), &heard.prefix);
    if (heard.prefix && *line && !strcmp(line, heard.last)) {
        heard.again++;
        return;
    }
    note_again();
    note(line);
    strcpy(heard.last, line);
}

/* Keeps the error lines of this thread from now on. NULL: no longer. */
EXPORT void sm_hear(char *text, size_t size)
{
    if (heard.text)
        note_again();
    heard.text = text;
    heard.size = size;
    heard.used = 0;
    heard.prefix = 1;
    heard.last[0] = 0;
    if (text)
        text[0] = 0;
}

EXPORT void sm_init(void)
{
    av_log_set_callback(hear);
}

EXPORT void sm_error_text(int error, char *text, size_t size)
{
    av_strerror(error, text, size);
}

/* ------------------------------------------------------------------------------------------------ file */

typedef struct SmReader {
    void *state;
    int (*read)(void *state, uint8_t *to, int size);              /* bytes, 0 at the end, or -errno */
    int64_t (*seek)(void *state, int64_t offset, int whence);     /* the new place, or the size for AVSEEK_SIZE */
} SmReader;

/* What a decoder needs to know of the video. Nothing changes it, so many threads may use it. */
typedef struct SmTrack {
    AVCodecParameters *par;
    AVRational tb;
} SmTrack;

/* Descriptions of the pictures (parameter sets): which one each of them is, and a number made of its bytes. */
typedef struct Sets {
    int32_t names[64];
    uint64_t sums[64];
    int count;
} Sets;

typedef struct SmFile {
    AVFormatContext *ic;
    AVIOContext *io;
    SmReader reader;
    int skip;                                                     /* pictures that are not wanted: 0 none, 1 those no other needs, 2 all but key pictures */
    int video, audio, lengths;                                    /* lengths: bytes in front of each unit of H.264 and HEVC, 0 = start codes */
    Sets header, now;                                             /* those the file begins with, and those that hold at the moment */
    int64_t next;                                                 /* when the next picture is due, INT64_MIN = unknown */
    int begun;                                                    /* a packet was read since the last jump */
    int64_t top;                                                  /* the latest picture since then */
    int top_number;                                               /* the number by which H.264 or HEVC puts it into order */
    AVCodecParserContext *parser;                                 /* finds that number */
    AVCodecContext *parsed;
    uint8_t *front;                                               /* what it gets of a packet */
    unsigned front_size;
} SmFile;

typedef struct SmInfo {
    int64_t duration, start;                                      /* microseconds, INT64_MIN = unknown */
    int32_t streams, video, audio;                                /* how many, and the index of the first one of each kind or -1 */
    int32_t tb_num, tb_den, width, height, depth;
    int32_t codec;                                                /* 1 H.264, 2 HEVC, 3 AV1 or VP9, 4 another known one, 0 none */
    int32_t delay;                                                /* pictures that wait until it is their turn to be shown */
    int32_t plain;                                                /* a container with one time for every picture and none that jumps: 1 Matroska,
                                                                     2 MP4, whose index has the times of decoding */
    int32_t wide;                                                 /* the pictures fill 64 x 36 without bars */
    int32_t leads;                                                /* H.264, and no other stream begins where the file does */
} SmInfo;

static int read_some(void *state, uint8_t *to, int size)
{
    SmFile *f = state;
    int n = f->reader.read(f->reader.state, to, size);
    return n == 0 ? AVERROR_EOF : n;
}

static int64_t seek_to(void *state, int64_t offset, int whence)
{
    SmFile *f = state;
    return f->reader.seek(f->reader.state, offset, whence & ~AVSEEK_FORCE);
}

static int first_of(const AVFormatContext *ic, enum AVMediaType type)
{
    for (unsigned i = 0; i < ic->nb_streams; i++)
        if (ic->streams[i]->codecpar->codec_type == type)
            return i;
    return -1;
}

static int unit_lengths(const AVCodecParameters *par)
{
    const uint8_t *x = par->extradata;
    if (par->codec_id == AV_CODEC_ID_H264 && par->extradata_size >= 7 && x[0] == 1)
        return (x[4] & 3) + 1;
    if (par->codec_id == AV_CODEC_ID_HEVC && par->extradata_size >= 23 && (x[0] || x[1] || x[2] > 1))
        return (x[21] & 3) + 1;
    return 0;
}

EXPORT void sm_close(SmFile *f)
{
    if (!f)
        return;
    av_parser_close(f->parser);
    avcodec_free_context(&f->parsed);
    av_free(f->front);
    avformat_close_input(&f->ic);
    if (f->io)
        av_freep(&f->io->buffer);
    avio_context_free(&f->io);
    av_free(f);
}

static void look_at_header(SmFile *f);

/* Reads a little of every stream to learn what the header does not say, as ffmpeg and ffprobe do. ffmpeg tells the decoders of this look
 * too which pictures it does not want, and learns less then: with H.264 it counts pictures until it knows when the first one is shown.
 * When too few come the video has no beginning, and the file begins where its sound does. */
static int look_inside(AVFormatContext *ic, int skip)
{
    const int count = ic->nb_streams;
    AVDictionary **options = av_calloc(count + 1, sizeof(*options));
    int ret;
    if (!options)
        return AVERROR(ENOMEM);
    for (int i = 0; skip && i < count; i++)
        if (ic->streams[i]->codecpar->codec_type == AVMEDIA_TYPE_VIDEO)
            av_dict_set(&options[i], "skip_frame", skip == 1 ? "noref" : "nokey", 0);
    ret = avformat_find_stream_info(ic, options);
    for (int i = 0; i < count; i++)
        av_dict_free(&options[i]);
    av_free(options);
    return ret;
}

EXPORT SmFile *sm_open(const char *name, SmReader reader, int skip, int *error)
{
    AVDictionary *options = NULL;
    SmFile *f = av_mallocz(sizeof(*f));
    uint8_t *buffer = av_malloc(1 << 17);
    int ret = AVERROR(ENOMEM);
    if (!f || !buffer) {
        av_free(buffer);
        goto fail;
    }
    f->reader = reader;
    f->skip = skip;
    f->io = avio_alloc_context(buffer, 1 << 17, 0, f, read_some, NULL, seek_to);
    if (!f->io) {
        av_free(buffer);
        goto fail;
    }
    f->ic = avformat_alloc_context();
    if (!f->ic)
        goto fail;
    f->ic->pb = f->io;
    av_dict_set(&options, "scan_all_pmts", "1", 0);
    ret = avformat_open_input(&f->ic, name, NULL, &options);
    av_dict_free(&options);
    if (ret < 0)
        goto fail;
    if ((ret = look_inside(f->ic, skip)) < 0)
        goto fail;
    f->next = AV_NOPTS_VALUE;
    f->video = first_of(f->ic, AVMEDIA_TYPE_VIDEO);
    f->audio = first_of(f->ic, AVMEDIA_TYPE_AUDIO);
    if (f->video >= 0) {                                          /* now: FFmpeg may drop the header when the file is damaged further on */
        const AVCodecParameters *par = f->ic->streams[f->video]->codecpar;
        f->lengths = unit_lengths(par);
        look_at_header(f);
        if (par->codec_id == AV_CODEC_ID_H264 || par->codec_id == AV_CODEC_ID_HEVC) {
            f->parser = av_parser_init(par->codec_id);
            f->parsed = avcodec_alloc_context3(NULL);
            if (!f->parser || !f->parsed || avcodec_parameters_to_context(f->parsed, par) < 0) {
                ret = AVERROR(ENOMEM);
                goto fail;
            }
            f->parser->flags |= PARSER_FLAG_COMPLETE_FRAMES;
        }
    }
    return f;
fail:
    *error = ret;
    if (f && !f->ic && f->io) {                                   /* avformat_open_input() frees the context when it fails */
        av_freep(&f->io->buffer);
        avio_context_free(&f->io);
    }
    sm_close(f);
    return NULL;
}

/* Does the filter "scale" leave no room for bars in 64 x 36? */
static int fills(int width, int height)
{
    return width > 0 && height > 0 && av_rescale(36, width, height) >= 64 && av_rescale(64, height, width) >= 36;
}

/* Does it say how large the pictures are (SPS, or whatever AV1 and VP9 have)? */
static int is_form(int name)
{
    return !name || name >> 8 == 7 || name >> 8 == 33;
}

static int codec_kind(enum AVCodecID id)
{
    switch (id) {
    case AV_CODEC_ID_H264: return 1;
    case AV_CODEC_ID_HEVC: return 2;
    case AV_CODEC_ID_AV1:
    case AV_CODEC_ID_VP9: return 3;
    default: return avcodec_find_decoder(id) ? 4 : 0;
    }
}

/* Does the file begin with the video, and nothing else with it? */
static int leads(const SmFile *f)
{
    for (unsigned i = 0; i < f->ic->nb_streams; i++) {
        const AVStream *st = f->ic->streams[i];
        const enum AVMediaType type = st->codecpar->codec_type;
        if ((int)i != f->video && (type == AVMEDIA_TYPE_AUDIO || type == AVMEDIA_TYPE_VIDEO) && st->start_time != AV_NOPTS_VALUE &&
            av_rescale_q(st->start_time, st->time_base, AV_TIME_BASE_Q) <= f->ic->start_time)
            return 0;
    }
    return f->ic->start_time != AV_NOPTS_VALUE;
}

EXPORT void sm_info(const SmFile *f, SmInfo *out)
{
    memset(out, 0, sizeof(*out));
    out->duration = f->ic->duration == AV_NOPTS_VALUE ? INT64_MIN : f->ic->duration;
    out->start = f->ic->start_time == AV_NOPTS_VALUE ? INT64_MIN : f->ic->start_time;
    out->streams = f->ic->nb_streams;
    out->video = f->video;
    out->audio = f->audio;
    out->plain = !strcmp(f->ic->iformat->name, "matroska,webm") ? 1 : !strncmp(f->ic->iformat->name, "mov,", 4) ? 2 : 0;
    if (f->video >= 0) {
        const AVStream *st = f->ic->streams[f->video];
        const AVPixFmtDescriptor *d = av_pix_fmt_desc_get(st->codecpar->format);
        int forms = 0;
        for (int i = 0; i < f->header.count; i++)
            forms += is_form(f->header.names[i]);
        out->tb_num = st->time_base.num;
        out->tb_den = st->time_base.den;
        out->width = st->codecpar->width;
        out->height = st->codecpar->height;
        out->codec = codec_kind(st->codecpar->codec_id);
        out->leads = st->codecpar->codec_id == AV_CODEC_ID_H264 && leads(f);
        out->delay = st->codecpar->video_delay;
        out->depth = d ? d->comp[0].depth : 0;
        out->wide = fills(st->codecpar->width, st->codecpar->height) &&
                    !av_packet_side_data_get(st->codecpar->coded_side_data, st->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
        if (st->disposition & AV_DISPOSITION_ATTACHED_PIC || forms > 1)
            out->plain = 0;                                       /* with two forms the pictures can change without a word in the packets */
    }
}

EXPORT void sm_track_free(SmTrack *t)
{
    if (t)
        avcodec_parameters_free(&t->par);
    av_free(t);
}

/* NULL when there is no video or no decoder for it. */
EXPORT SmTrack *sm_track_new(const SmFile *f)
{
    SmTrack *t;
    if (f->video < 0 || !avcodec_find_decoder(f->ic->streams[f->video]->codecpar->codec_id) || !(t = av_mallocz(sizeof(*t))))
        return NULL;
    t->par = avcodec_parameters_alloc();
    t->tb = f->ic->streams[f->video]->time_base;
    if (!t->par || avcodec_parameters_copy(t->par, f->ic->streams[f->video]->codecpar) < 0) {
        sm_track_free(t);
        return NULL;
    }
    return t;
}

/* Where `ffmpeg -ss` goes, from what the header and the first look say. Nothing may be discarded yet: the place depends on it. */
EXPORT int sm_seek(SmFile *f, int64_t start)
{
    int64_t to = start + (f->ic->start_time == AV_NOPTS_VALUE ? 0 : f->ic->start_time);
    if (!(f->ic->iformat->flags & AVFMT_SEEK_TO_PTS))
        for (unsigned i = 0; i < f->ic->nb_streams; i++)
            if (f->ic->streams[i]->codecpar->video_delay) {
                to -= 3 * AV_TIME_BASE / 23;
                break;
            }
    for (unsigned i = 0; i < f->ic->nb_streams; i++)
        f->ic->streams[i]->discard = AVDISCARD_DEFAULT;
    f->next = f->video < 0 ? AV_NOPTS_VALUE : av_rescale_q(to, AV_TIME_BASE_Q, f->ic->streams[f->video]->time_base);
    f->begun = 0;
    return avformat_seek_file(f->ic, -1, INT64_MIN, to, to, 0);
}

EXPORT void sm_only(SmFile *f, int stream)
{
    for (unsigned i = 0; i < f->ic->nb_streams; i++)
        f->ic->streams[i]->discard = (int)i == stream ? AVDISCARD_DEFAULT : AVDISCARD_ALL;
}

/* The times of the pictures of the video at which the index lets one begin, in units of the stream. Returns how many there are. The
 * index is only read when somebody wants to go somewhere: sm_seek() comes first. */
EXPORT int sm_cues(const SmFile *f, int64_t *times, int room)
{
    AVStream *st = f->video < 0 ? NULL : f->ic->streams[f->video];
    int count = st ? avformat_index_get_entries_count(st) : 0;
    for (int i = 0; i < count && i < room; i++)
        times[i] = avformat_index_get_entry(st, i)->timestamp;
    return count;
}

/* The places of the file its index knows, in bytes, and their times in microseconds after the beginning. Returns how many there are. */
EXPORT int sm_index(const SmFile *f, int64_t *places, int64_t *times, int room)
{
    int64_t zero = f->ic->start_time == AV_NOPTS_VALUE ? 0 : f->ic->start_time;
    AVStream *best = NULL;                                        /* the index is mostly that of the pictures, but not always */
    int count = 0;
    for (unsigned i = 0; i < f->ic->nb_streams; i++)
        if (avformat_index_get_entries_count(f->ic->streams[i]) > count)
            count = avformat_index_get_entries_count(best = f->ic->streams[i]);
    for (int i = 0; i < count && i < room; i++) {
        const AVIndexEntry *e = avformat_index_get_entry(best, i);
        places[i] = e->pos;
        times[i] = av_rescale_q(e->timestamp, best->time_base, AV_TIME_BASE_Q) - zero;
    }
    return count;
}

/* ------------------------------------------------------------------------------------------------ packets */

typedef struct SmPacket {
    int64_t pts, dts, duration, pos;                              /* times in units of the stream, INT64_MIN = none */
    int32_t size, flags, layer;
} SmPacket;

enum {
    KEY = 1,                                                      /* the file lets one begin here, whether a decoder can or not */
    CLEAN = 2,                                                    /* decoding can begin here and every later picture is right */
    LONELY = 4,                                                   /* no picture of its own layer needs it: what -skip_frame noref leaves out */
    ODD = 8,                                                      /* something the quick way does not know */
    CHANGE = 16,                                                  /* the pictures look different from here on, or some before it get lost */
    HEAD = 32,                                                    /* later pictures need it even when it is LONELY itself */
    NEW = 64                                                      /* H.264 begins to count the pictures anew */
};

/* The number of a description, never 0. */
static uint64_t sum_of(const uint8_t *p, int size)
{
    uint64_t sum = 0xcbf29ce484222325u;
    while (size > 0 && !p[size - 1])                              /* none ends with a zero: that is padding */
        size--;
    for (int i = 0; i < size; i++)
        sum = (sum ^ p[i]) * 0x100000001b3u;
    return sum | 1;
}

/* 0: there is none with this name. */
static uint64_t find_set(const Sets *all, int name)
{
    for (int i = 0; i < all->count; i++)
        if (all->names[i] == name)
            return all->sums[i];
    return 0;
}

/* It takes the place of the one with the same name. 0: there is no room for another one. */
static int put_set(Sets *to, int name, uint64_t sum)
{
    int i = 0;
    while (i < to->count && to->names[i] != name)
        i++;
    if (i == (int)FF_ARRAY_ELEMS(to->names))
        return 0;
    to->names[i] = name;
    to->sums[i] = sum;
    to->count = FFMAX(to->count, i + 1);
    return 1;
}

static uint32_t golomb(const uint8_t *p, int size, int *bit)
{
    int zeros = 0;
    uint32_t v = 0;
    while (*bit < size * 8 && !(p[*bit >> 3] >> (7 - (*bit & 7)) & 1) && zeros < 31)
        zeros++, ++*bit;
    ++*bit;
    for (int i = 0; i < zeros && *bit < size * 8; i++, ++*bit)
        v = v << 1 | (p[*bit >> 3] >> (7 - (*bit & 7)) & 1);
    return (1u << zeros) - 1 + v;
}

/* The inside of a unit. */
typedef struct Inside {
    const uint8_t *p, *end;
    int zeros;
} Inside;

/* The next byte, or -1. A 3 after two zeros is none: it only keeps what follows from looking like the beginning of a unit. */
static int byte_of(Inside *in)
{
    if (in->zeros >= 2 && in->p < in->end && *in->p == 3)
        in->p++, in->zeros = 0;
    if (in->p >= in->end)
        return -1;
    in->zeros = *in->p ? 0 : in->zeros + 1;
    return *in->p++;
}

/* The kind of a message, or its length. */
static int number_of(Inside *in)
{
    int byte, sum = 0;
    while ((byte = byte_of(in)) == 255)
        sum += 255;
    return sum + FFMAX(byte, 0);
}

/* After this message: 0 every picture from here on is exact, 1 it takes a while or is only nearly right, -1 it says nothing about that. */
static int recovery(const uint8_t *p, int size)
{
    Inside in = {p + 1, p + size, 0};
    while (in.end - in.p > 2) {
        const int type = number_of(&in), length = number_of(&in);
        uint8_t head[8];
        int count = 0, bit = 0, byte = 0;
        for (int i = 0; i < length && (byte = byte_of(&in)) >= 0; i++)
            if (count < 8)
                head[count++] = byte;
        if (byte < 0)                                             /* it is cut off: FFmpeg does not look at it either */
            break;
        if (type == 6 && count) {
            uint32_t frames = golomb(head, count, &bit);
            return frames || bit >= count * 8 || !(head[bit >> 3] >> (7 - (bit & 7)) & 1);
        }
    }
    return -1;
}

/* What is in the units of a packet of H.264 or HEVC, or in one of AV1 or VP9. */
typedef struct Units {
    enum AVCodecID codec;
    int flags, layer, pictures, lonely;
    int begins;                                                   /* so many pictures of H.264, or halves of them (fields), begin in it */
    const uint8_t *first;                                         /* the first unit with a part of a picture */
    int first_size;
    Sets sets;
} Units;

/* A description of H.264 (SPS 7, PPS 8) or HEVC (VPS 32, SPS 33, PPS 34). */
static void look_at_set(Units *u, const uint8_t *p, int size, int type)
{
    const int at = type == 7 ? 4 : type == 8 ? 1 : 2;             /* where its number stands */
    const uint64_t sum = sum_of(p, size);
    int name = type << 8, bit = 0;
    u->flags |= HEAD;
    if (size <= at)
        return;
    if (type == 32)
        name |= p[at] >> 4;
    else if (type != 33)
        name |= golomb(p + at, FFMIN(size - at, 8), &bit) & 255;
    else                                                          /* here it stands far behind, and there is hardly ever a second one: count */
        while (find_set(&u->sets, name) && find_set(&u->sets, name) != sum)
            name++;
    if (!put_set(&u->sets, name, sum))
        u->flags |= ODD;
}

static void look_at_unit(Units *u, const uint8_t *p, int size)
{
    if (size < 2)
        return;
    if (u->codec == AV_CODEC_ID_H264) {
        int type = p[0] & 31, whole = type == 6 ? recovery(p, size) : -1;
        if (type == 5 || whole == 0)
            u->flags |= type == 5 ? CLEAN | NEW : CLEAN;
        if (whole > 0 || (type >= 2 && type <= 4))
            u->flags |= ODD;
        if (type >= 1 && type <= 5) {
            if (!u->pictures++) {
                u->first = p;
                u->first_size = size;
            }
            u->lonely += !(p[0] >> 5 & 3);
            u->begins += p[1] >> 7;
        }
        if (type == 7 || type == 8)
            look_at_set(u, p, size, type);
    } else {
        int type = p[0] >> 1 & 63;
        if ((p[0] & 1) || p[1] >> 3)                              /* another view */
            return;
        if (type >= 32 && type <= 34)
            look_at_set(u, p, size, type);
        if (type == 36 || type == 37)                             /* the end of a sequence: the next pictures begin a new one */
            u->flags |= HEAD | CHANGE;
        if (type >= 32)
            return;
        if (type >= 16 && type <= 23) {
            u->flags |= type == 19 || type == 20 ? CLEAN | NEW : CLEAN;
            if (size > 2 && p[2] & 0x40)                          /* pictures that were not shown yet are thrown away */
                u->flags |= CHANGE;
        }
        if (!u->pictures++) {
            u->first = p;
            u->first_size = size;
        }
        u->lonely += type < 16 && !(type & 1);
        u->layer = FFMAX(u->layer, (p[1] & 7) - 1);
    }
}

/* lengths: bytes in front of each unit, 0 = start codes. */
static void look_at_units(Units *u, const uint8_t *p, int size, int lengths)
{
    const uint8_t *end = p + size, *begin = NULL;
    if (lengths) {
        while (end - p >= 4) {                                    /* the decoder takes no packet with a wrong or empty length in it */
            uint32_t n = 0;
            for (int i = 0; i < lengths; i++)
                n = n << 8 | *p++;
            if (!n || n > (uint32_t)(end - p)) {
                u->flags |= ODD;
                break;
            }
            look_at_unit(u, p, n);
            p += n;
        }
        return;
    }
    for (; p + 3 <= end; p++)
        if (!p[0] && !p[1] && p[2] == 1) {
            if (begin)
                look_at_unit(u, begin, p - begin);
            begin = p += 3;
            p--;
        }
    if (begin)
        look_at_unit(u, begin, end - begin);
}

/* What a key picture of AV1 or VP9 looks like. */
static void look_at_key(Units *u, const uint8_t *p, int size)
{
    if (u->codec == AV_CODEC_ID_VP9 && size > 8) {                /* the profile, and after four bytes the colours and the size */
        const uint8_t form[] = {p[0] & 0x30, p[4], p[5], p[6], p[7], p[8] & 0xf0};
        put_set(&u->sets, 0, sum_of(form, sizeof(form)));
    }
    while (u->codec == AV_CODEC_ID_AV1 && size > 1) {
        int head = p[0] & 4 ? 2 : 1, more = p[0] & 2;
        uint64_t n = more ? 0 : size - head;
        for (int shift = 0; more && head < size && shift < 56; shift += 7) {
            n |= (uint64_t)(p[head] & 127) << shift;
            more = p[head++] & 128;
        }
        if (n > (uint64_t)FFMAX(size - head, 0))
            return;
        if ((p[0] >> 3 & 15) == 1)                                /* the description of the sequence */
            put_set(&u->sets, 0, sum_of(p + head, n));
        p += head + n;
        size -= head + n;
    }
}

/* The descriptions in the header of the file. */
static void look_at_header(SmFile *f)
{
    const AVCodecParameters *par = f->ic->streams[f->video]->codecpar;
    const int hevc = par->codec_id == AV_CODEC_ID_HEVC, size = par->extradata_size, step = hevc ? 3 : 1;
    const uint8_t *x = par->extradata, *end = x + size;
    Units u = {.codec = par->codec_id};
    if (par->codec_id == AV_CODEC_ID_AV1 && size > 4)
        look_at_key(&u, x + 4, size - 4);
    if ((hevc || par->codec_id == AV_CODEC_ID_H264) && !f->lengths)
        look_at_units(&u, x, size, 0);
    if (f->lengths) {
        const int lists = hevc ? x[22] : 2;                       /* H.264 has one of SPS and one of PPS */
        x += hevc ? 23 : 5;
        for (int k = 0; k < lists && end - x >= step; k++) {
            int count = hevc ? AV_RB16(x + 1) : k ? x[0] : x[0] & 31;
            x += step;
            for (; count > 0 && end - x >= 2; count--) {
                const int n = FFMIN(AV_RB16(x), end - x - 2);
                look_at_unit(&u, x + 2, n);
                x += 2 + n;
            }
        }
    }
    f->header = u.sets;
}

/* FFmpeg's parser is quick when it gets no more of a packet than what stands before the picture, and the beginning of that. */
static const AVCodecParserContext *parse(SmFile *f, const AVPacket *pkt, const Units *u)
{
    const int at = u->first ? u->first - pkt->data : 0, part = FFMIN(u->first_size, 1000);
    uint8_t *out;
    int got;
    if (u->first)
        av_fast_padded_malloc(&f->front, &f->front_size, at + part);
    if (!u->first || !f->front)
        return NULL;
    memcpy(f->front, pkt->data, at + part);
    for (int i = 1; i <= f->lengths; i++)                         /* the unit is shorter now */
        f->front[at - i] = i > 2 ? 0 : part >> 8 * (i - 1);
    av_parser_parse2(f->parser, f->parsed, &out, &got, f->front, at + part, AV_NOPTS_VALUE, AV_NOPTS_VALUE, -1);
    return f->parser;
}

static int look_at_order(SmFile *f, const AVPacket *pkt, const Units *u)
{
    const AVCodecParserContext *s = parse(f, pkt, u);
    const int fresh = !f->begun || u->flags & NEW;
    int flags = 0;
    if (!s)
        return ODD;
    /* The pictures are numbered in the order they are shown. Where a film was cut the numbers may go back while the times go on: there
     * the decoder brings the pictures into another order, or drops some. */
    if (!fresh && (pkt->pts > f->top) != (s->output_picture_number > f->top_number))
        flags = CHANGE;
    if (fresh || flags || pkt->pts > f->top) {
        f->top = pkt->pts;
        f->top_number = s->output_picture_number;
    }
    if (u->begins == 1 && (s->picture_structure == AV_PICTURE_STRUCTURE_TOP_FIELD || s->picture_structure == AV_PICTURE_STRUCTURE_BOTTOM_FIELD))
        flags |= ODD;                                             /* the other half of the picture has a packet of its own */
    return flags;
}

static void look_at(SmFile *f, const AVPacket *pkt, SmPacket *out)
{
    Units u = {.codec = f->ic->streams[f->video]->codecpar->codec_id};
    const int units = u.codec == AV_CODEC_ID_H264 || u.codec == AV_CODEC_ID_HEVC;
    if (units) {
        look_at_units(&u, pkt->data, pkt->size, f->lengths);
        if (!u.pictures || (u.lonely && u.lonely != u.pictures))
            u.flags |= ODD;
        else if (u.lonely)
            u.flags |= LONELY;
        u.flags |= look_at_order(f, pkt, &u);
    } else if (pkt->flags & AV_PKT_FLAG_KEY) {
        u.flags |= CLEAN;
        look_at_key(&u, pkt->data, pkt->size);
    }
    if (!f->begun)
        f->now = f->header;
    for (int i = 0; i < u.sets.count; i++) {
        if (f->begun && is_form(u.sets.names[i]) && find_set(&f->now, u.sets.names[i]) != u.sets.sums[i])
            u.flags |= CHANGE;
        if (!put_set(&f->now, u.sets.names[i], u.sets.sums[i]))
            u.flags |= ODD;
    }
    /* Whoever begins here knows the header and this packet. When something else holds he gets other pictures than one who comes by. */
    for (int i = 0; units && u.flags & CLEAN && i < f->now.count; i++)
        if (f->now.sums[i] != find_set(&f->header, f->now.names[i]) && f->now.sums[i] != find_set(&u.sets, f->now.names[i]))
            u.flags |= CHANGE;
    out->flags |= u.flags;
    out->layer = u.layer;
}

/* ffmpeg does not believe a time that is more than 30 hours off. */
static int is_far(const SmFile *f, int64_t time)
{
    const AVRational tb = f->ic->streams[f->video]->time_base;
    const int64_t far = 29LL * 3600 * AV_TIME_BASE, off = av_sat_sub64(av_rescale_q(time, tb, AV_TIME_BASE_Q), av_rescale_q(f->next, tb, AV_TIME_BASE_Q));
    return f->next != AV_NOPTS_VALUE && time != AV_NOPTS_VALUE && (off > far || off < -far);
}

/* Can a seek lead to this packet? For some codecs its own flag only says what a parser found in it, and not what the file calls it. */
static int is_listed(const SmFile *f, const AVPacket *pkt)
{
    const int64_t time = f->ic->iformat->flags & AVFMT_SEEK_TO_PTS ? pkt->dts : pkt->pts;      /* MP4 goes by the other one */
    const AVIndexEntry *e = avformat_index_get_entry_from_timestamp(f->ic->streams[f->video], time, AVSEEK_FLAG_BACKWARD);
    return pkt->flags & AV_PKT_FLAG_KEY || (e && e->timestamp == time);
}

/* The next packet of the video after sm_seek(), or NULL: error is 0 at the end of the file. A file that breaks off ends there, as for
 * ffmpeg. */
EXPORT AVPacket *sm_next(SmFile *f, SmPacket *out, int *error)
{
    const unsigned before = complaints;
    AVPacket *pkt = av_packet_alloc();
    int ret = pkt ? 0 : AVERROR(ENOMEM);
    while (ret >= 0 && (ret = av_read_frame(f->ic, pkt)) >= 0) {
        if (pkt->stream_index != f->video) {
            av_packet_unref(pkt);
            continue;
        }
        memset(out, 0, sizeof(*out));
        out->pts = pkt->pts;
        out->dts = pkt->dts;
        out->duration = pkt->duration;
        out->pos = pkt->pos;
        out->size = pkt->size;
        out->flags = (is_listed(f, pkt) ? KEY : 0) | (pkt->flags & (AV_PKT_FLAG_CORRUPT | AV_PKT_FLAG_DISCARD) || pkt->side_data_elems ? ODD : 0);
        if (is_far(f, pkt->pts) || is_far(f, pkt->dts))
            out->flags |= ODD;
        if (complaints != before)
            out->flags |= CHANGE;                                 /* the file is damaged here, and nobody knows how much is missing */
        look_at(f, pkt, out);
        f->next = (pkt->dts == AV_NOPTS_VALUE ? pkt->pts : pkt->dts) + pkt->duration;
        f->begun = 1;
        return pkt;
    }
    av_packet_free(&pkt);
    *error = ret == AVERROR_EOF ? 0 : ret;
    return NULL;
}

EXPORT void sm_packet_free(AVPacket *pkt)
{
    av_packet_free(&pkt);
}

/* ------------------------------------------------------------------------------------------------ decoder */

typedef struct SmDecoder {
    AVCodecContext *c;
    AVFrame *frame;
    AVFrame *near;                                                /* where pictures from the graphics card go */
    enum AVPixelFormat card;                                      /* pictures in this form are still on it */
    int used;                                                     /* it comes from another place of the file */
    enum AVColorSpace space;                                      /* the meaning of the colours when it was new */
    enum AVColorRange range;
    atomic_int upset;                                             /* it found something broken since then */
    int forgiving;                                                /* pictures from before that place are missing, until the next flush */
    atomic_int first;                                             /* the number of the first picture after them, or NOBODY */
} SmDecoder;
#define NOBODY (-1)

/* Whose thread is it? The threads of a decoder share its `opaque`. */
static SmDecoder *decoder_of(void *from)
{
    return from && *(const AVClass **)from == avcodec_get_class() ? ((AVCodecContext *)from)->opaque : NULL;
}

/* FFmpeg reports everything that is wrong with a picture, but it does not mark every such picture. How the broken part looks depends on
 * what was in that memory before, so only the long way gives the same as ffmpeg.
 * Two of these lines only say that a list of old pictures was not as expected. A healthy film in H.264 has them too when the decoder
 * begins in the middle of it. */
static void upset(void *from, const char *format)
{
    static const char *const mild[] = { "mmco: unref short failure", "number of reference frames" };
    SmDecoder *d = decoder_of(from);
    if (!d)
        return;
    for (int i = 0; i < 2; i++)
        if (d->forgiving && !strncmp(format, mild[i], strlen(mild[i])))
            return;
    atomic_store(&d->upset, 1);
}

/* In H.264 the pictures that others need are numbered, and where some are missing FFmpeg puts something else in their place without a
 * complaint. Before the first picture that can be as it should be: there it goes back as far as pictures may be needed. Anywhere else the
 * file has a hole. */
static void gap(void *from, int number, int before)
{
    SmDecoder *d = decoder_of(from);
    int nobody = NOBODY;
    if (!d)
        return;
    if (d->forgiving && (before < 0 || before > number || number - before > ((AVCodecContext *)from)->refs))
        atomic_compare_exchange_strong(&d->first, &nobody, number);
    if (atomic_load(&d->first) != number)
        atomic_store(&d->upset, 1);
}

/* So many pictures of this size may be held back at most, as the levels of HEVC have it. FFmpeg makes room for 16 of any size, which is half
 * a gigabyte for 4K. */
static int held_back(int64_t size)
{
    const int64_t most = 8912896;
    return size <= most / 4 ? 16 : size <= most / 2 ? 12 : size <= most / 4 * 3 ? 8 : 6;
}

/* NONE is an error, and the processor takes the film: when the card cannot do this one, or has no memory left. The same happens to one that
 * holds back more than it may. */
static enum AVPixelFormat on_card(AVCodecContext *c, const enum AVPixelFormat *offered)
{
    const SmDecoder *d = c->opaque;
    const enum AVPixelFormat *p = offered;
    AVBufferRef *frames = NULL;
    while (*p != AV_PIX_FMT_NONE && *p != d->card)
        p++;
    if (*p == AV_PIX_FMT_NONE || avcodec_get_hw_frames_parameters(c, c->hw_device_ctx, *p, &frames) < 0)
        return AV_PIX_FMT_NONE;
    /* One more to work at, one that was given out, and two so that nobody waits. */
    ((AVHWFramesContext *)frames->data)->initial_pool_size = held_back((int64_t)c->coded_width * c->coded_height) + 4;
    if (av_hwframe_ctx_init(frames) < 0) {
        av_buffer_unref(&frames);
        return AV_PIX_FMT_NONE;
    }
    av_buffer_unref(&c->hw_frames_ctx);
    c->hw_frames_ctx = frames;
    return *p;
}

/* The form of pictures that are still on a card of this kind, or NONE if it cannot decode them. */
static enum AVPixelFormat form_on(const AVCodec *codec, enum AVHWDeviceType kind)
{
    const AVCodecHWConfig *way;
    for (int i = 0; (way = avcodec_get_hw_config(codec, i)); i++)
        if ((way->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX) && way->device_type == kind)
            return way->pix_fmt;
    return AV_PIX_FMT_NONE;
}

/* adapter: the number of the graphics card as DXGI counts them. */
EXPORT AVBufferRef *sm_card_open(int adapter)
{
    AVBufferRef *card = NULL;
    char which[16];
    snprintf(which, sizeof(which), "%d", adapter);
    return av_hwdevice_ctx_create(&card, AV_HWDEVICE_TYPE_D3D11VA, which, NULL, 0) < 0 ? NULL : card;
}

EXPORT void sm_card_close(AVBufferRef *card)
{
    av_buffer_unref(&card);
}

EXPORT void sm_decoder_free(SmDecoder *d)
{
    if (!d)
        return;
    avcodec_free_context(&d->c);
    av_frame_free(&d->frame);
    av_frame_free(&d->near);
    av_free(d);
}

static SmDecoder *decoder_for(const AVCodecParameters *par, AVRational tb, int threads, AVBufferRef *card, int skip)
{
    const AVCodec *codec = avcodec_find_decoder(par->codec_id);
    SmDecoder *d = av_mallocz(sizeof(*d));
    if (!codec || !d)
        goto fail;
    d->card = AV_PIX_FMT_NONE;
    d->frame = av_frame_alloc();
    d->near = av_frame_alloc();
    d->c = avcodec_alloc_context3(codec);
    if (!d->frame || !d->near || !d->c || avcodec_parameters_to_context(d->c, par) < 0)
        goto fail;
    d->space = d->c->colorspace;
    d->range = d->c->color_range;
    d->c->pkt_timebase = tb;
    d->c->thread_count = threads;
    d->c->apply_cropping = 0;                                     /* done after decoding, like ffmpeg */
    d->c->skip_frame = skip;
    d->c->opaque = d;
    d->first = NOBODY;
    /* Where a picture was never there, 7.1 shows others another one instead. 5.1 does not. */
    if (par->codec_id == AV_CODEC_ID_H264)
        av_opt_set_int(d->c->priv_data, "noref_gray", 0, 0);
    if (card) {
        d->card = form_on(codec, ((const AVHWDeviceContext *)card->data)->type);
        d->c->get_format = on_card;
        d->c->err_recognition |= AV_EF_EXPLODE;                   /* no card gets to see a picture with something broken in it */
        d->c->hw_device_ctx = av_buffer_ref(card);
        if (d->card == AV_PIX_FMT_NONE || !d->c->hw_device_ctx)
            goto fail;
    }
    if (avcodec_open2(d->c, codec, NULL) < 0)
        goto fail;
    return d;
fail:
    sm_decoder_free(d);
    return NULL;
}

/* Is it for the graphics cards? build.sh says what FFmpeg may use them for: only that, where the processor is slower. Small films are not:
 * the processor is through with them at once, and where nothing has to be scaled libswscale makes other colours out of the pictures of a
 * card. */
EXPORT int sm_track_for_cards(const SmTrack *t)
{
    const AVCodec *codec = avcodec_find_decoder(t->par->codec_id);
    return codec && (int64_t)t->par->width * t->par->height > 500000 && form_on(codec, AV_HWDEVICE_TYPE_D3D11VA) != AV_PIX_FMT_NONE;
}

EXPORT SmDecoder *sm_decoder_new(const SmTrack *t, int threads, AVBufferRef *card)
{
    return decoder_for(t->par, t->tb, threads, card, AVDISCARD_DEFAULT);
}

/* NULL: nothing more comes, give out what is left. */
EXPORT int sm_decoder_send(SmDecoder *d, const AVPacket *pkt)
{
    const int size = d->c->extradata_size;
    AVPacket *own;
    uint8_t *header;
    int ret;
    if (!pkt || !d->used || !size || (d->c->codec_id != AV_CODEC_ID_H264 && d->c->codec_id != AV_CODEC_ID_HEVC))
        return avcodec_send_packet(d->c, pkt);
    /* What the packets there said about the pictures does not hold here: only the header does. */
    own = av_packet_clone(pkt);
    header = own ? av_packet_new_side_data(own, AV_PKT_DATA_NEW_EXTRADATA, size) : NULL;
    if (header)
        memcpy(header, d->c->extradata, size);
    ret = header ? avcodec_send_packet(d->c, own) : AVERROR(ENOMEM);
    av_packet_free(&own);
    d->used = 0;
    return ret;
}

/* 1 a picture, 0 none before the next packet, 2 all given out, or an error. */
EXPORT int sm_decoder_receive(SmDecoder *d, int64_t *pts, int64_t *duration)
{
    int ret;
    av_frame_unref(d->frame);
    ret = avcodec_receive_frame(d->c, d->frame);
    if (ret == AVERROR(EAGAIN))
        return 0;
    if (ret == AVERROR_EOF)
        return 2;
    if (ret < 0)
        return ret;
    if (atomic_load(&d->upset) || d->frame->decode_error_flags || (d->frame->flags & AV_FRAME_FLAG_CORRUPT))
        return AVERROR_INVALIDDATA;
    *pts = d->frame->best_effort_timestamp;
    *duration = d->frame->duration;
    return 1;
}

/* Before the first packet: until the next flush it does not mind that pictures from before the place where it begins are missing. */
EXPORT void sm_decoder_forgive(SmDecoder *d)
{
    d->forgiving = 1;
}

EXPORT void sm_decoder_flush(SmDecoder *d)
{
    avcodec_flush_buffers(d->c);
    d->used = 1;
    d->forgiving = 0;
    atomic_store(&d->first, NOBODY);
    atomic_store(&d->upset, 0);
}

/* Is it like a new one after that? Pictures that do not say what their colours mean get the meaning of the ones before them, and here those
 * may be from another place. */
EXPORT int sm_decoder_like_new(const SmDecoder *d)
{
    return d->c->colorspace == d->space && d->c->color_range == d->range;
}

/* Fetches the picture from the graphics card, always into the same memory: with new memory for each it takes twice as long. */
static int fetch(SmDecoder *d, int grey)
{
    AVFrame *frame = d->frame, *near = d->near, *out, from, to;
    const AVHWFramesContext *all = (const AVHWFramesContext *)frame->hw_frames_ctx->data;
    int ret;
    if (near->format != all->sw_format || near->width != all->width || near->height != all->height || !av_frame_is_writable(near)) {
        av_frame_unref(near);
        near->format = all->sw_format;
        near->width = all->width;
        near->height = all->height;
        if ((ret = av_frame_get_buffer(near, 0)) < 0)
            return ret;
    }
    from = *frame;
    to = *near;
    if (grey)                                                     /* no second plane, no colours */
        to.data[1] = NULL;
    if ((ret = av_hwframe_transfer_data(&to, &from, 0)) < 0)
        return ret;
    if (!(out = av_frame_alloc()))
        return AVERROR(ENOMEM);
    if ((ret = av_frame_ref(out, near)) >= 0 && (ret = av_frame_copy_props(out, frame)) >= 0) {
        /* What comes off on the left is rounded down so that every plane stays aligned to 32 bytes. The processor keeps the two colours
         * apart, so for its pictures that means twice as many points: both have to show the same. */
        out->crop_left = frame->crop_left & ~(size_t)(av_pix_fmt_desc_get(near->format)->comp[0].depth > 8 ? 31 : 63);
        out->crop_right = frame->crop_right;
        out->crop_top = frame->crop_top;
        out->crop_bottom = frame->crop_bottom;
        out->width = frame->width;
        out->height = frame->height;
        av_frame_unref(frame);
        av_frame_move_ref(frame, out);
    }
    av_frame_free(&out);
    return ret;
}

/* The picture as it is shown: in the memory, and without the lines that are not part of it. grey: nobody needs its colours. */
EXPORT int sm_decoder_settle(SmDecoder *d, int grey)
{
    int ret = d->card != AV_PIX_FMT_NONE && d->frame->format == d->card ? fetch(d, grey) : 0;
    return ret < 0 ? ret : av_frame_apply_cropping(d->frame, 0);
}

static void sum_points(uint64_t lane[4], const uint16_t *v, int n)
{
    const uint64_t odd = 0x9E3779B97F4A7C15u;                     /* no difference gets lost when it is multiplied with an odd number */
    uint64_t w[4];
    for (; n >= 16; n -= 16, v += 16) {
        memcpy(w, v, sizeof(w));
        for (int k = 0; k < 4; k++)
            lane[k] = (lane[k] ^ w[k]) * odd;
    }
    for (; n > 0; n--)
        lane[n & 3] = (lane[n & 3] ^ *v++) * odd;
}

/* One number for all points of the last picture. It is the same for every form with the same points: the processor keeps the two colours
 * apart and cards do not. 0: that cannot be said. */
EXPORT uint64_t sm_decoder_sum(const SmDecoder *d)
{
    const AVFrame *f = d->frame;
    const AVPixFmtDescriptor *form = av_pix_fmt_desc_get(f->format);
    uint64_t lane[4] = {1, 2, 3, 4};
    uint16_t *line;
    if (!form || form->flags & (AV_PIX_FMT_FLAG_HWACCEL | AV_PIX_FMT_FLAG_BE | AV_PIX_FMT_FLAG_BITSTREAM) || form->nb_components != 3)
        return 0;
    if (!(line = av_malloc_array(f->width, sizeof(*line))))
        return 0;
    for (int k = 0; k < 3; k++) {
        const AVComponentDescriptor *c = &form->comp[k];
        int w = k ? AV_CEIL_RSHIFT(f->width, form->log2_chroma_w) : f->width;
        int h = k ? AV_CEIL_RSHIFT(f->height, form->log2_chroma_h) : f->height;
        for (int y = 0; y < h; y++) {
            const uint8_t *from = f->data[c->plane] + y * (ptrdiff_t)f->linesize[c->plane] + c->offset;
            if (c->depth > 8)
                for (int x = 0; x < w; x++)
                    line[x] = AV_RL16(from + x * c->step) >> c->shift;
            else
                for (int x = 0; x < w; x++)
                    line[x] = from[x * c->step];
            sum_points(lane, line, w);
        }
    }
    av_free(line);
    for (int k = 1; k < 4; k++)
        lane[0] = (lane[0] ^ lane[k]) * 0x9E3779B97F4A7C15u + k;
    return lane[0] | 1;
}

/* The grey points of a picture as the decoder left them. */
typedef struct SmPlane {
    const uint8_t *points;
    int64_t stride;                                               /* bytes from one line to the next */
    int32_t width, height, depth, shift;                          /* depth: bits of a point, that stand so many bits too high */
} SmPlane;

/* 1: they can be read from there, and stay until the next call. 0: the filters have to do it, because something is unusual. */
EXPORT int sm_decoder_plane(const SmDecoder *d, SmPlane *to)
{
    const uint64_t strange = AV_PIX_FMT_FLAG_HWACCEL | AV_PIX_FMT_FLAG_BE | AV_PIX_FMT_FLAG_BITSTREAM | AV_PIX_FMT_FLAG_PAL | AV_PIX_FMT_FLAG_RGB |
                             AV_PIX_FMT_FLAG_FLOAT | AV_PIX_FMT_FLAG_ALPHA;
    const AVFrame *f = d->frame;
    const AVPixFmtDescriptor *form = av_pix_fmt_desc_get(f->format);
    const AVComponentDescriptor *c = form ? form->comp : NULL;
    if (!form || form->flags & strange || form->nb_components != 3 || c->plane || c->offset || c->depth < 8 || c->depth > 14 ||
        c->step != (c->depth > 8 ? 2 : 1) || f->linesize[0] <= 0 || f->color_range == AVCOL_RANGE_JPEG || !strncmp(form->name, "yuvj", 4) ||
        av_frame_get_side_data(f, AV_FRAME_DATA_DISPLAYMATRIX))
        return 0;
    *to = (SmPlane){f->data[0], f->linesize[0], f->width, f->height, c->depth, c->shift};
    return 1;
}

/* The size of the last picture. */
EXPORT void sm_decoder_size(const SmDecoder *d, int *width, int *height)
{
    *width = d->frame->width;
    *height = d->frame->height;
}

/* Does the last picture fill 64 x 36 without bars? */
EXPORT int sm_decoder_wide(const SmDecoder *d)
{
    return fills(d->frame->width, d->frame->height) && !av_frame_get_side_data(d->frame, AV_FRAME_DATA_DISPLAYMATRIX);
}

/* ------------------------------------------------------------------------------------------------ filters */

enum { FROM_ANY = 1, FROM_ZERO = 2 };                             /* for trim: with -t only, and with -ss */

typedef struct SmChain {
    AVFilterGraph *graph;
    AVFilterContext *in, *out;
    char *filters, *formats;                                      /* what the pictures go through, and the forms allowed at the end */
    int64_t length;                                               /* microseconds let through, INT64_MAX = all */
    int trim, width, height, format, rate;
    enum AVColorSpace space;
    enum AVColorRange range;
    AVRational tb, sar;
    AVChannelLayout layout;
    int32_t turned[9];
    int sound, has_turned;
    int out_width, out_height;                                    /* the size of the pictures that came out first, 0 = none yet */
    int fresh;                                                    /* every picture could be the first one: for windows decoded in pieces */
    AVFrame *frame;
} SmChain;

static void chain_reset(SmChain *k)
{
    avfilter_graph_free(&k->graph);
    k->in = k->out = NULL;
}

EXPORT void sm_chain_free(SmChain *k)
{
    if (!k)
        return;
    chain_reset(k);
    av_frame_free(&k->frame);
    av_channel_layout_uninit(&k->layout);
    av_free(k->filters);
    av_free(k->formats);
    av_free(k);
}

static SmChain *chain_new(const char *filters, const char *formats, int sound, int trim, int64_t length)
{
    SmChain *k = av_mallocz(sizeof(*k));
    if (!k)
        return NULL;
    k->filters = av_strdup(filters);
    k->formats = av_strdup(formats);
    k->frame = av_frame_alloc();
    k->sound = sound;
    k->trim = trim;
    k->length = length;
    if (!k->filters || !k->formats || !k->frame) {
        sm_chain_free(k);
        return NULL;
    }
    return k;
}

EXPORT SmChain *sm_chain_new(const char *filters, const char *formats)
{
    SmChain *k = chain_new(filters, formats, 0, 0, INT64_MAX);
    if (k)
        k->fresh = 1;
    return k;
}

static int put(SmChain *k, AVFilterContext **last, const char *name, const char *options)
{
    AVFilterContext *next;
    int ret = avfilter_graph_create_filter(&next, avfilter_get_by_name(name), NULL, options, NULL, k->graph);
    if (ret < 0 || (ret = avfilter_link(*last, 0, next, 0)) < 0)
        return ret;
    *last = next;
    return 0;
}

/* A phone held upright: the picture is turned before anything else, by the rules of ffmpeg. */
static int put_upright(SmChain *k, AVFilterContext **last)
{
    const int32_t *m = k->turned;
    char text[64];
    double theta;
    int ret = 0;
    if (!k->has_turned)
        return 0;
    theta = -round(av_display_rotation_get(m));
    theta -= 360 * floor(theta / 360 + 0.9 / 360);
    if (fabs(theta - 90) < 1.0)
        return put(k, last, "transpose", m[3] > 0 ? "cclock_flip" : "clock");
    if (fabs(theta - 180) < 1.0) {
        if (m[0] < 0)
            ret = put(k, last, "hflip", NULL);
        return ret < 0 || m[4] >= 0 ? ret : put(k, last, "vflip", NULL);
    }
    if (fabs(theta - 270) < 1.0)
        return put(k, last, "transpose", m[3] < 0 ? "clock_flip" : "cclock");
    if (fabs(theta) > 1.0) {
        snprintf(text, sizeof(text), "%f*PI/180", theta);
        return put(k, last, "rotate", text);
    }
    return m[4] < 0 ? put(k, last, "vflip", NULL) : 0;
}

static int put_trim(SmChain *k, AVFilterContext **last)
{
    AVFilterContext *next = avfilter_graph_alloc_filter(k->graph, avfilter_get_by_name(k->sound ? "atrim" : "trim"), "window");
    int ret = next ? 0 : AVERROR(ENOMEM);
    if (ret >= 0 && k->length != INT64_MAX)
        ret = av_opt_set_int(next, "durationi", k->length, AV_OPT_SEARCH_CHILDREN);
    if (ret >= 0 && k->trim == FROM_ZERO)
        ret = av_opt_set_int(next, "starti", 0, AV_OPT_SEARCH_CHILDREN);
    if (ret < 0 || (ret = avfilter_init_str(next, NULL)) < 0 || (ret = avfilter_link(*last, 0, next, 0)) < 0)
        return ret;
    *last = next;
    return 0;
}

/* What comes out must not change when the recording does: from now on it is like the first time. */
static int chain_settle(SmChain *k)
{
    char *formats;
    if (k->out_width || k->fresh)
        return 0;
    if (k->sound) {
        formats = av_asprintf("%s:sample_rates=%d", k->formats, av_buffersink_get_sample_rate(k->out));
        k->out_width = 1;
    } else {
        const char *more = strchr(k->formats, ':');
        formats = av_asprintf("pix_fmts=%s%s", av_get_pix_fmt_name(av_buffersink_get_format(k->out)), more ? more : "");
        k->out_width = av_buffersink_get_w(k->out);
        k->out_height = av_buffersink_get_h(k->out);
    }
    if (!formats)
        return AVERROR(ENOMEM);
    av_free(k->formats);
    k->formats = formats;
    return 0;
}

/* What the pictures go through. libswscale makes a picture more than 64 times smaller in two steps. When its points have more than 8 bits,
 * version 7.1 changes the range of the brightness in both of them, and the picture gets too much contrast. So the first step is written
 * down here, the way FFmpeg does it. Free it afterwards. */
static char *steps_of(const SmChain *k)
{
    const char *scale = k->sound ? NULL : strstr(k->filters, "scale=");
    const AVPixFmtDescriptor *form = k->sound ? NULL : av_pix_fmt_desc_get(k->format);
    int w, h;
    if (!scale || !form || form->comp[0].depth <= 8 || k->has_turned || sscanf(scale, "scale=%d:%d", &w, &h) != 2)
        return av_strdup(k->filters);
    if (strstr(scale, "=decrease")) {
        const int64_t wide = av_rescale(h, k->width, k->height), high = av_rescale(w, k->height, k->width);
        w = FFMIN(w, wide);
        h = FFMIN(h, high);
    }
    if (4LL * k->width < 255LL * w && 4LL * k->height < 257LL * h)
        return av_strdup(k->filters);
    return av_asprintf("%.*sscale=%d:%d,format=%s,%s", (int)(scale - k->filters), k->filters, (int)sqrt((double)k->width * w),
                       (int)sqrt((double)k->height * h), form->flags & AV_PIX_FMT_FLAG_ALPHA ? "yuva420p" : "yuv420p", scale);
}

static int chain_build(SmChain *k)
{
    char text[512], layout[128];
    AVFilterContext *last;
    AVFilterInOut *in = NULL, *out = NULL;
    int ret;
    chain_reset(k);
    k->graph = avfilter_graph_alloc();
    if (!k->graph)
        return AVERROR(ENOMEM);
    k->graph->nb_threads = 1;                                     /* many files and places are worked on at once instead */
    if (k->sound) {
        av_channel_layout_describe(&k->layout, layout, sizeof(layout));
        snprintf(text, sizeof(text), "time_base=%d/%d:sample_rate=%d:sample_fmt=%s:channel_layout=%s", k->tb.num, k->tb.den, k->rate,
                 av_get_sample_fmt_name(k->format), layout);
    } else {
        snprintf(text, sizeof(text), "video_size=%dx%d:pix_fmt=%d:time_base=%d/%d:pixel_aspect=%d/%d:colorspace=%d:range=%d", k->width, k->height, k->format,
                 k->tb.num, k->tb.den, k->sar.num, FFMAX(k->sar.den, 1), k->space, k->range);
    }
    if ((ret = avfilter_graph_create_filter(&k->in, avfilter_get_by_name(k->sound ? "abuffer" : "buffer"), "in", text, NULL, k->graph)) < 0)
        return ret;
    last = k->in;
    if (!k->sound && (ret = put_upright(k, &last)) < 0)
        return ret;
    if (k->trim && (ret = put_trim(k, &last)) < 0)
        return ret;
    if (*k->filters) {
        out = avfilter_inout_alloc();
        in = avfilter_inout_alloc();
        if (!in || !out) {
            avfilter_inout_free(&in);
            avfilter_inout_free(&out);
            return AVERROR(ENOMEM);
        }
        out->name = av_strdup("in");
        out->filter_ctx = last;
        /* The end of the text is linked by hand below, so the text ends in a filter that does nothing. */
        in->name = av_strdup("out");
        ret = avfilter_graph_create_filter(&in->filter_ctx, avfilter_get_by_name(k->sound ? "anull" : "null"), "end", NULL, NULL, k->graph);
        last = in->filter_ctx;
        if (ret >= 0) {
            char *steps = steps_of(k);
            ret = steps ? avfilter_graph_parse_ptr(k->graph, steps, &in, &out, NULL) : AVERROR(ENOMEM);
            av_free(steps);
        }
        avfilter_inout_free(&in);
        avfilter_inout_free(&out);
        if (ret < 0)
            return ret;
    }
    snprintf(text, sizeof(text), "%d:%d:flags=bicubic", k->out_width, k->out_height);
    if (!k->sound && k->out_width && (ret = put(k, &last, "scale", text)) < 0)
        return ret;
    if ((ret = put(k, &last, k->sound ? "aformat" : "format", k->formats)) < 0)
        return ret;
    if ((ret = avfilter_graph_create_filter(&k->out, avfilter_get_by_name(k->sound ? "abuffersink" : "buffersink"), "out", NULL, NULL, k->graph)) < 0)
        return ret;
    if ((ret = avfilter_link(last, 0, k->out, 0)) < 0 || (ret = avfilter_graph_config(k->graph, NULL)) < 0)
        return ret;
    return chain_settle(k);
}

/* Is the chain made for frames like this one? ffmpeg makes a new one when the picture or the sound changes its form. The meaning of the
 * colours does not count for it. But where pictures come from anywhere in the film, one must not depend on what another said. */
static int chain_fits(SmChain *k, const AVFrame *f)
{
    const AVFrameSideData *side = k->sound ? NULL : av_frame_get_side_data(f, AV_FRAME_DATA_DISPLAYMATRIX);
    int fits = k->graph && k->format == f->format;
    if (k->sound)
        fits = fits && k->rate == f->sample_rate && !av_channel_layout_compare(&k->layout, &f->ch_layout);
    else
        fits = fits && k->width == f->width && k->height == f->height && k->has_turned == !!side &&
               (!side || !memcmp(k->turned, side->data, sizeof(k->turned))) &&
               (!k->fresh || (k->space == f->colorspace && k->range == f->color_range));
    if (fits)
        return 0;
    k->format = f->format;
    if (k->sound) {
        k->rate = f->sample_rate;
        k->tb = (AVRational){1, f->sample_rate};
        return FFMIN(av_channel_layout_copy(&k->layout, &f->ch_layout), 0) < 0 ? AVERROR(ENOMEM) : 1;
    }
    k->width = f->width;
    k->height = f->height;
    k->space = f->colorspace;
    k->range = f->color_range;
    k->sar = f->sample_aspect_ratio;
    k->has_turned = !!side;
    if (side)
        memcpy(k->turned, side->data, sizeof(k->turned));
    return 1;
}

/* push: AV_BUFFERSRC_FLAG_PUSH, all that comes of it is made at once, or 0, each picture when it is asked for. */
static int chain_add(SmChain *k, AVFrame *f, int push)
{
    const enum AVColorSpace said = f->colorspace;
    int ret = chain_fits(k, f);
    if (ret > 0 && (ret = chain_build(k)) < 0)
        chain_reset(k);
    if (ret < 0)
        return ret;
    /* What colours mean counts in 5.1 only when red, green and blue are made of them, and a picture that does not say it is BT.601 then.
     * In 7.1 such a picture is like the first one of the chain, and all others are changed to be like that one. */
    if (!k->sound) {
        if (!(av_pix_fmt_desc_get(av_buffersink_get_format(k->out))->flags & AV_PIX_FMT_FLAG_RGB))
            f->colorspace = k->space;
        else if (said == AVCOL_SPC_UNSPECIFIED)
            f->colorspace = AVCOL_SPC_BT470BG;
    }
    ret = av_buffersrc_add_frame_flags(k->in, f, AV_BUFFERSRC_FLAG_KEEP_REF | push);
    f->colorspace = said;                                         /* the same picture may go through others too */
    return ret;
}

static int copy_out(const AVFrame *f, uint8_t *to, int size)
{
    int need = av_image_get_buffer_size(f->format, f->width, f->height, 1);
    if (need != size)
        return AVERROR(EINVAL);
    return av_image_copy_to_buffer(to, size, (const uint8_t *const *)f->data, f->linesize, f->format, f->width, f->height, 1);
}

static int chain_pull(SmChain *k, SmDecoder *d, int tb_num, int tb_den)
{
    int ret;
    k->tb = (AVRational){tb_num, tb_den};
    if ((ret = chain_add(k, d->frame, AV_BUFFERSRC_FLAG_PUSH)) < 0)
        return ret;
    av_frame_unref(k->frame);
    return av_buffersink_get_frame(k->out, k->frame);
}

/* The picture the decoder gave last, through the chain, into `to`. */
EXPORT int sm_chain_pixels(SmChain *k, SmDecoder *d, int tb_num, int tb_den, uint8_t *to, int size)
{
    int ret = chain_pull(k, d, tb_num, tb_den);
    if (ret >= 0)
        ret = copy_out(k->frame, to, size);
    av_frame_unref(k->frame);
    return ret;
}

/* The same as a picture of its own, for sm_jpeg_add(). size: the bytes it holds. */
EXPORT AVFrame *sm_chain_frame(SmChain *k, SmDecoder *d, int tb_num, int tb_den, int *size, int *error)
{
    int ret = chain_pull(k, d, tb_num, tb_den);
    AVFrame *own = ret < 0 ? NULL : av_frame_alloc();
    if (!own) {
        *error = ret < 0 ? ret : AVERROR(ENOMEM);
        return NULL;
    }
    av_frame_move_ref(own, k->frame);
    *size = av_image_get_buffer_size(own->format, own->width, own->height, 1);
    return own;
}

EXPORT void sm_frame_free(AVFrame *frame)
{
    av_frame_free(&frame);
}

/* ------------------------------------------------------------------------------------------------ JPEG and back */

/* The first detector sees its pictures the way `ffmpeg ... thumb-%05d.jpg` leaves them: small, and with the marks of JPEG in them.
 * How strong those are depends on the pictures before, so all of a window go through one encoder, in order. */
typedef struct SmJpeg {
    AVCodecContext *c;
    AVPacket *pkt;
    int64_t next;
    uint8_t *pixels;
    unsigned room;
    int width, height;
} SmJpeg;

struct jpeg_trouble {
    struct jpeg_error_mgr base;
    jmp_buf back;
};

static void jpeg_gives_up(j_common_ptr c)
{
    longjmp(((struct jpeg_trouble *)c->err)->back, 1);
}

static void jpeg_says_nothing(j_common_ptr c, int level)
{
    (void)c;
    (void)level;
}

/* As OpenCV reads it: blue, green, red. */
static int jpeg_read(SmJpeg *j, const uint8_t *data, int size)
{
    struct jpeg_decompress_struct c;
    struct jpeg_trouble trouble;
    c.err = jpeg_std_error(&trouble.base);
    trouble.base.error_exit = jpeg_gives_up;
    trouble.base.emit_message = jpeg_says_nothing;
    if (setjmp(trouble.back)) {
        jpeg_destroy_decompress(&c);
        return AVERROR_INVALIDDATA;
    }
    jpeg_create_decompress(&c);
    jpeg_mem_src(&c, data, size);
    jpeg_read_header(&c, TRUE);
    c.out_color_space = JCS_EXT_BGR;
    c.out_color_components = 3;
    jpeg_start_decompress(&c);
    j->width = c.output_width;
    j->height = c.output_height;
    av_fast_malloc(&j->pixels, &j->room, (size_t)j->width * j->height * 3);
    if (!j->pixels)
        longjmp(trouble.back, 1);
    while (c.output_scanline < c.output_height) {
        JSAMPROW row = j->pixels + (size_t)c.output_scanline * j->width * 3;
        jpeg_read_scanlines(&c, &row, 1);
    }
    jpeg_finish_decompress(&c);
    jpeg_destroy_decompress(&c);
    return 0;
}

EXPORT void sm_jpeg_free(SmJpeg *j)
{
    if (!j)
        return;
    avcodec_free_context(&j->c);
    av_packet_free(&j->pkt);
    av_free(j->pixels);
    av_free(j);
}

EXPORT SmJpeg *sm_jpeg_new(void)
{
    SmJpeg *j = av_mallocz(sizeof(*j));
    if (j && !(j->pkt = av_packet_alloc())) {
        sm_jpeg_free(j);
        return NULL;
    }
    return j;
}

static int jpeg_open(SmJpeg *j, const AVFrame *f, AVRational rate)
{
    const AVCodec *codec = avcodec_find_encoder(AV_CODEC_ID_MJPEG);
    if (!codec || !(j->c = avcodec_alloc_context3(codec)))
        return AVERROR(ENOMEM);
    j->c->width = f->width;
    j->c->height = f->height;
    j->c->pix_fmt = f->format;
    j->c->sample_aspect_ratio = f->sample_aspect_ratio;
    j->c->color_range = f->color_range;
    j->c->color_primaries = f->color_primaries;
    j->c->color_trc = f->color_trc;
    j->c->colorspace = f->colorspace;
    j->c->chroma_sample_location = f->chroma_location;
    j->c->field_order = f->flags & AV_FRAME_FLAG_INTERLACED ? f->flags & AV_FRAME_FLAG_TOP_FIELD_FIRST ? AV_FIELD_TT : AV_FIELD_BB : AV_FIELD_PROGRESSIVE;
    j->c->time_base = av_inv_q(rate);
    j->c->framerate = rate;
    j->c->thread_count = 0;
    j->c->flags |= AV_CODEC_FLAG_FRAME_DURATION | AV_CODEC_FLAG_COPY_OPAQUE;
    return avcodec_open2(j->c, codec, NULL);
}

/* With an odd number of points ffmpeg 5.1 has no last column and no last line of the colours: it takes the ones before them. */
static int drop_last_colours(AVFrame *f)
{
    const AVPixFmtDescriptor *form = av_pix_fmt_desc_get(f->format);
    const int wide = f->width & 1 && form->log2_chroma_w, high = f->height & 1 && form->log2_chroma_h;
    const int w = AV_CEIL_RSHIFT(f->width, form->log2_chroma_w), h = AV_CEIL_RSHIFT(f->height, form->log2_chroma_h);
    int ret = wide || high ? av_frame_make_writable(f) : 0;
    for (int i = 1; i < 3 && ret >= 0; i++) {
        for (int y = 0; y < h && wide && w > 1; y++)
            f->data[i][y * f->linesize[i] + w - 1] = f->data[i][y * f->linesize[i] + w - 2];
        if (high && h > 1)
            memcpy(f->data[i] + (h - 1) * f->linesize[i], f->data[i] + (h - 2) * f->linesize[i], w);
    }
    return ret;
}

static int jpeg_encode(SmJpeg *j, AVFrame *small, AVRational rate, uint8_t *copy, int room)
{
    int ret;
    if ((!j->c && (ret = jpeg_open(j, small, rate)) < 0) || (ret = drop_last_colours(small)) < 0)
        return ret;
    small->pts = j->next++;
    small->duration = 1;
    small->pict_type = AV_PICTURE_TYPE_NONE;
    small->quality = j->c->global_quality;
    if ((ret = avcodec_send_frame(j->c, small)) < 0 || (ret = avcodec_receive_packet(j->c, j->pkt)) < 0)
        return ret;
    ret = jpeg_read(j, j->pkt->data, j->pkt->size);
    if (ret >= 0 && copy) {                                       /* the file itself, to compare it with the one of ffmpeg */
        if (j->pkt->size <= room)
            memcpy(copy, j->pkt->data, j->pkt->size);
        ret = j->pkt->size;
    }
    av_packet_unref(j->pkt);
    return ret;
}

/* The next picture of the window. copy: where the file itself goes, or NULL; its size is returned. */
EXPORT int sm_jpeg_add(SmJpeg *j, const AVFrame *small, int rate_num, int rate_den, uint8_t *copy, int room)
{
    AVFrame *own = av_frame_clone(small);
    int ret = own ? jpeg_encode(j, own, (AVRational){rate_num, rate_den}, copy, room) : AVERROR(ENOMEM);
    av_frame_free(&own);
    return ret;
}

EXPORT const uint8_t *sm_jpeg_pixels(const SmJpeg *j, int *width, int *height)
{
    *width = j->width;
    *height = j->height;
    return j->pixels;
}

/* ------------------------------------------------------------------------------------------------ times */

/* How ffmpeg 5.1 makes the times of a stream begin at the window and follow each other. Microseconds. */
typedef struct Clock {
    int64_t offset;                                               /* goes to every time of the file */
    int64_t last;                                                 /* what the file said of the last packet */
    int64_t now, next;                                            /* when the last packet was due, and when the next one is */
    int64_t shown, after;                                         /* when the last picture or sound was due, and what follows it */
    int turned, begun;                                            /* turned: the counter of the file did not run over just now */
} Clock;

/* Where the file begins for ffmpeg: recordings begin with the stream that is used, but only when the window begins there too. */
static int64_t zero_of(const SmFile *f, const AVStream *st, int64_t start)
{
    int64_t zero = f->ic->start_time;
    if (zero == AV_NOPTS_VALUE)
        return 0;
    if (start <= 0 && st->start_time != AV_NOPTS_VALUE && st->pts_wrap_bits < 64 && f->ic->iformat->flags & AVFMT_TS_DISCONT)
        zero = FFMAX(zero, av_rescale_q(st->start_time, st->time_base, AV_TIME_BASE_Q));
    return zero;
}

/* start: that of the window, or -1. */
static Clock clock_for(const SmFile *f, const AVStream *st, int64_t start)
{
    return (Clock){.offset = -(zero_of(f, st, start) + FFMAX(start, 0)), .next = AV_NOPTS_VALUE};
}

static void shift(AVPacket *pkt, int64_t by, AVRational tb)
{
    by = av_rescale_q(by, AV_TIME_BASE_Q, tb);
    if (pkt->dts != AV_NOPTS_VALUE)
        pkt->dts += by;
    if (pkt->pts != AV_NOPTS_VALUE)
        pkt->pts += by;
}

static int64_t unwrapped(Clock *x, const AVStream *st, int64_t from, int64_t time)
{
    if (time == AV_NOPTS_VALUE || time <= from + (1LL << (st->pts_wrap_bits - 1)))
        return time;
    x->turned = 0;
    return time - (1LL << st->pts_wrap_bits);
}

/* The next packet of the stream. Its times become those of the window. */
static void fix_times(const SmFile *f, const AVStream *st, Clock *x, AVPacket *pkt)
{
    const int jumps = f->ic->iformat->flags & AVFMT_TS_DISCONT;
    const int64_t far = 10LL * AV_TIME_BASE, absurd = 30LL * 3600 * AV_TIME_BASE;
    const AVRational tb = st->time_base;
    if (!x->turned && f->ic->start_time != AV_NOPTS_VALUE && st->pts_wrap_bits < 63) {
        int64_t from = av_rescale_q(f->ic->start_time, AV_TIME_BASE_Q, tb);
        x->turned = 1;
        pkt->dts = unwrapped(x, st, from, pkt->dts);
        pkt->pts = unwrapped(x, st, from, pkt->pts);
    }
    shift(pkt, x->offset, tb);
    if (pkt->dts != AV_NOPTS_VALUE) {
        int64_t dts = av_rescale_q_rnd(pkt->dts, tb, AV_TIME_BASE_Q, AV_ROUND_NEAR_INF | AV_ROUND_PASS_MINMAX);
        int64_t off = dts - (x->next == AV_NOPTS_VALUE ? x->last : x->next);
        if (jumps && (FFABS(off) > far || (x->next != AV_NOPTS_VALUE && dts + AV_TIME_BASE / 10 < FFMAX(x->now, x->shown)))) {
            x->offset -= off;
            shift(pkt, -off, tb);
        } else if (!jumps && x->next != AV_NOPTS_VALUE) {
            if (FFABS(off) > absurd)
                pkt->dts = AV_NOPTS_VALUE;
            if (pkt->pts != AV_NOPTS_VALUE && FFABS(av_rescale_q(pkt->pts, tb, AV_TIME_BASE_Q) - x->next) > absurd)
                pkt->pts = AV_NOPTS_VALUE;
        }
    }
    if (pkt->dts != AV_NOPTS_VALUE)
        x->last = av_rescale_q(pkt->dts, tb, AV_TIME_BASE_Q);
    if (!x->begun)
        x->now = st->avg_frame_rate.num ? -st->codecpar->video_delay * AV_TIME_BASE / av_q2d(st->avg_frame_rate) : 0;
    x->begun = 1;
    if (x->next == AV_NOPTS_VALUE)
        x->next = x->now;
    if (pkt->dts != AV_NOPTS_VALUE) {
        x->next = av_rescale_q(pkt->dts, tb, AV_TIME_BASE_Q);
        if (st->codecpar->codec_type == AVMEDIA_TYPE_AUDIO)
            x->after = x->next;
    }
    x->now = x->next;
    x->shown = x->after;
}

/* The decoder was asked once: for the packet, which lasts so long (0 = nobody knows), or for one more picture of it. */
static void pass(Clock *x, int64_t length)
{
    x->next = x->now != AV_NOPTS_VALUE && length ? x->next + length : AV_NOPTS_VALUE;
}

/* Something came out of the decoder. What comes next follows it. */
static void show(Clock *x, int64_t after)
{
    x->now = x->next;
    x->shown = x->after = after;
}

/* ------------------------------------------------------------------------------------------------ sound */

/* The times of a file are rough (thousandths): between them samples are counted. */
typedef struct Count {
    int64_t before;                                               /* the time of the last packet */
    int64_t due;                                                  /* the next sample */
} Count;

/* The time of a sound in samples. pkt: the packet it is made of, NULL when it is not the first one of it. */
static void sound_time(Count *c, const Clock *x, const AVPacket *pkt, AVFrame *f, AVRational tb)
{
    const AVRational unit = {1, f->sample_rate};
    if (f->pts == AV_NOPTS_VALUE && pkt)
        f->pts = pkt->pts;
    if (f->pts == AV_NOPTS_VALUE) {
        f->pts = x->now;
        tb = AV_TIME_BASE_Q;
    }
    if (pkt && pkt->duration && c->before != AV_NOPTS_VALUE && pkt->pts != AV_NOPTS_VALUE && pkt->pts - c->before > pkt->duration)
        c->due = AV_NOPTS_VALUE;
    if (pkt)
        c->before = pkt->pts;
    if (f->pts != AV_NOPTS_VALUE)
        f->pts = av_rescale_delta(tb, f->pts, unit, f->nb_samples, &c->due, unit);
    f->duration = f->nb_samples;
    f->time_base = unit;
}

/* Every print has a plan of FFTW, which makes and drops them for one thread at a time. */
static pthread_mutex_t plans = PTHREAD_MUTEX_INITIALIZER;

typedef struct Listener {
    ChromaprintContext *print;
    int rate, samples;
} Listener;

/* What chain gives out goes to Chromaprint. 0, or an error. */
static int listen(SmChain *k, Listener *l)
{
    int ret;
    while ((ret = av_buffersink_get_frame(k->out, k->frame)) >= 0) {
        if (!l->print) {
            l->rate = k->frame->sample_rate;
            pthread_mutex_lock(&plans);
            l->print = chromaprint_new(CHROMAPRINT_ALGORITHM_DEFAULT);
            pthread_mutex_unlock(&plans);
            if (!l->print || !chromaprint_start(l->print, l->rate, 2))
                return AVERROR_EXTERNAL;
        }
        if (!chromaprint_feed(l->print, (const int16_t *)k->frame->data[0], k->frame->nb_samples * 2))
            return AVERROR(EINVAL);
        l->samples += k->frame->nb_samples;
        av_frame_unref(k->frame);
    }
    return ret == AVERROR(EAGAIN) || ret == AVERROR_EOF ? 0 : ret;
}

/* One packet through the decoder and the chain (NULL: what is left). 1 when the window is full. */
static int hear_packet(SmDecoder *d, const AVPacket *pkt, SmChain *k, Clock *x, Count *c, Listener *l, AVRational tb, int *good, int *bad)
{
    int ret = avcodec_send_packet(d->c, pkt);
    if (ret < 0 && ret != AVERROR_EOF)
        return ++*bad, 0;
    for (;; pkt = NULL) {
        int64_t length;
        ret = avcodec_receive_frame(d->c, d->frame);
        if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF)
            return 0;
        if (ret < 0) {
            ++*bad;
            continue;
        }
        ++*good;
        if (d->frame->sample_rate <= 0)
            return AVERROR_INVALIDDATA;
        length = (int64_t)AV_TIME_BASE * d->frame->nb_samples / d->frame->sample_rate;
        sound_time(c, x, pkt, d->frame, tb);
        pass(x, length);
        show(x, x->after + length);
        ret = chain_add(k, d->frame, AV_BUFFERSRC_FLAG_PUSH);
        if (ret == AVERROR_EOF)
            return listen(k, l) < 0 ? AVERROR_EXTERNAL : 1;
        if (ret < 0 || (ret = listen(k, l)) < 0)
            return ret;
    }
}

/* The raw fingerprint of the first sound track from `start` on, `length` long (microseconds). Free it with sm_sound_free().
 * first: is told where the first packet is, when only the packets of this track will be opened from there on. */
EXPORT int sm_sound(SmFile *f, int64_t start, int64_t length, void (*first)(void *state, int64_t place), void *state, uint32_t **print, int *count)
{
    const AVStream *st;
    SmDecoder *d = NULL;
    SmChain *k = NULL;
    AVPacket *pkt = NULL;
    Listener l = {0};
    Count c = {AV_NOPTS_VALUE, AV_NOPTS_VALUE};
    Clock x;
    int ret, good = 0, bad = 0;
    *print = NULL;
    *count = 0;
    if (f->audio < 0)
        return AVERROR_STREAM_NOT_FOUND;
    if (strcmp(f->ic->iformat->name, "matroska,webm"))
        first = NULL;
    st = f->ic->streams[f->audio];
    sm_seek(f, start);
    sm_only(f, f->audio);
    x = clock_for(f, st, start);
    ret = AVERROR(ENOMEM);
    d = decoder_for(st->codecpar, st->time_base, 1, NULL, AVDISCARD_DEFAULT);
    if (!d)
        ret = AVERROR_DECODER_NOT_FOUND;
    k = chain_new("", "sample_fmts=s16:channel_layouts=stereo", 1, FROM_ZERO, length);
    pkt = av_packet_alloc();
    if (!d || !k || !pkt)
        goto end;
    ret = 0;
    while (ret == 0 && av_read_frame(f->ic, pkt) >= 0) {          /* a file that breaks off ends there */
        if (pkt->stream_index == f->audio && pkt->size) {
            if (first && pkt->pos > 0)
                first(state, pkt->pos);
            first = NULL;
            fix_times(f, st, &x, pkt);
            ret = hear_packet(d, pkt, k, &x, &c, &l, st->time_base, &good, &bad);
        }
        av_packet_unref(pkt);
    }
    if (ret == 0)
        ret = hear_packet(d, NULL, k, &x, &c, &l, st->time_base, &good, &bad);
    if (ret == 0 && k->graph) {
        ret = av_buffersrc_close(k->in, av_rescale_q(x.shown, AV_TIME_BASE_Q, k->tb), AV_BUFFERSRC_FLAG_PUSH);
        ret = ret < 0 ? ret : listen(k, &l);
    }
    if (ret >= 0 && bad > 2.0 / 3 * (good + bad))
        ret = AVERROR_INVALIDDATA;
    if (ret >= 0 && l.print)
        ret = chromaprint_finish(l.print) && chromaprint_get_raw_fingerprint(l.print, print, count) ? 0 : AVERROR_EXTERNAL;
end:
    if (l.print) {
        pthread_mutex_lock(&plans);
        chromaprint_free(l.print);
        pthread_mutex_unlock(&plans);
    }
    av_packet_free(&pkt);
    sm_chain_free(k);
    sm_decoder_free(d);
    return FFMIN(ret, 0);
}

EXPORT void sm_sound_free(uint32_t *print)
{
    chromaprint_dealloc(print);
}

/* ------------------------------------------------------------------------------------------------ the long way */

/* A small ffmpeg.exe: one window from the beginning to the end, one step after the other, with every odd rule of the original. For
 * files the quick way does not take, and to check the quick way. */
typedef struct SmAsk {
    int64_t start, length;                                        /* microseconds, -1 = not given */
    int64_t patience;                                             /* microseconds after which it is given up */
    void (*alive)(void);                                          /* is called again and again until then */
    const char *filters, *formats;                                /* filters: with fps= in it */
    int32_t every;                                                /* 1: pass every picture on with its time, 0: at an even pace */
    int32_t threads;
    int32_t whole;                                                /* 1: pass the pictures on as they are, for sm_jpeg_add(), 0: their pixels */
} SmAsk;

typedef struct SmShot {
    const uint8_t *pixels;                                        /* they stay until the call is over */
    AVFrame *frame;                                               /* for `whole`: belongs to whoever gets it */
    int64_t size;                                                 /* bytes of the pixels */
    double time;                                                  /* in seconds, for `every` */
    int32_t times;                                                /* how often it is put out */
} SmShot;

/* Return 0 to go on. */
typedef int (*SmTake)(void *state, const SmShot *shot);

/* The pace of what is put out. */
typedef struct Pace {
    int64_t next, count;                                          /* the place of the next picture, and how many came so far */
    AVFrame *shown;                                               /* the picture that came last */
    int lone;                                                     /* a file with one stream: nothing is filled in at the beginning */
    int64_t until;                                                /* when it takes too long */
} Pace;

/* How often ffmpeg writes the picture for place `at` so that the file keeps an even pace. before: so often it takes the last one again
 * instead. -1: far too often, it leaves this one out. */
static int64_t times(Pace *p, int64_t at, int64_t *before)
{
    int64_t missing = at - p->next, n;
    if (p->lone && !p->count && missing > 0) {
        p->next = at;
        missing = 0;
    }
    n = missing < -2 ? 0 : FFMAX(missing, 0) + 1;
    if (n > 3600 * 30 * 30)
        return -1;
    *before = p->shown->buf[0] ? FFMAX(missing - 1, 0) : 0;
    p->next += n;
    p->count += n;
    return n;
}

static int put_out(const SmAsk *ask, const AVFrame *f, int64_t n, double time, void *state, SmTake take)
{
    SmShot shot = {.time = time, .times = n};
    uint8_t *pixels = NULL;
    int ret;
    if (n <= 0)
        return 0;
    ret = shot.size = av_image_get_buffer_size(f->format, f->width, f->height, 1);
    if (ask->whole) {
        shot.frame = av_frame_clone(f);
    } else if (ret >= 0) {
        shot.pixels = pixels = av_malloc(FFMAX(ret, 1));
        ret = pixels ? copy_out(f, pixels, ret) : 0;
    }
    if (ret >= 0)
        ret = !shot.frame && !shot.pixels ? AVERROR(ENOMEM) : take(state, &shot) ? AVERROR_EXIT : 0;
    av_free(pixels);
    return ret;
}

/* As if the disk had not answered in time. */
#define LATE FFERRTAG(0xF8, 'L', 'A', 'T')

static int in_time(const SmAsk *ask, const Pace *p)
{
    ask->alive();
    return av_gettime_relative() > p->until ? LATE : 0;
}

/* Each picture on its own, not all at once: after a hole in the times the chain repeats one until the hole is filled, and nobody knows
 * how often that is: in a damaged file it can take days. 1: the window is full, 0: it is not, or an error. */
static int hand_on(SmChain *k, Pace *p, const SmAsk *ask, void *state, SmTake take)
{
    int ret;
    while ((ret = av_buffersink_get_frame(k->out, k->frame)) >= 0) {
        const int64_t pts = k->frame->pts;
        int64_t before = 0, n = ask->every ? 1 : times(p, pts, &before);
        double time = pts == AV_NOPTS_VALUE ? NAN : pts * av_q2d(av_buffersink_get_time_base(k->out));
        ret = in_time(ask, p);
        if (ret >= 0 && n >= 0) {
            if ((ret = put_out(ask, p->shown, before, time, state, take)) >= 0)
                ret = put_out(ask, k->frame, n - before, time, state, take);
            av_frame_unref(p->shown);
            av_frame_move_ref(p->shown, k->frame);
        }
        av_frame_unref(k->frame);
        if (ret < 0)
            return ret;
    }
    return ret == AVERROR(EAGAIN) ? 0 : ret == AVERROR_EOF ? 1 : ret;
}

/* How long a packet lasts, in microseconds. NULL: how long one usually does. 0: nobody knows. */
static int64_t lasts(const SmDecoder *d, const AVStream *st, const AVPacket *pkt)
{
    const AVRational rate = d->c->framerate;
    const AVCodecDescriptor *codec = avcodec_descriptor_get(st->codecpar->codec_id);
    const AVCodecParserContext *parser = av_stream_get_parser(st);
    const int parts = codec && codec->props & AV_CODEC_PROP_FIELDS ? 2 : 1;
    if (pkt && pkt->duration)
        return av_rescale_q(pkt->duration, st->time_base, AV_TIME_BASE_Q);
    if (rate.num <= 0 || rate.den <= 0)
        return 0;
    return (int64_t)AV_TIME_BASE * rate.den * (parser ? parser->repeat_pict + 1 : parts) / rate.num / parts;
}

/* The next picture. FFmpeg 5.1 lets one out of its HEVC decoder for every packet, 7.1 all that are ready: those wait here for the next
 * packets. fresh: nothing was asked for since the last one. */
static int receive(SmDecoder *d, AVFifo *waiting, int fresh, int over, int *bad)
{
    AVFrame *f;
    int ret = AVERROR(EAGAIN);
    if (d->c->codec_id != AV_CODEC_ID_HEVC || (over && !av_fifo_can_read(waiting)))
        return avcodec_receive_frame(d->c, d->frame);
    while (fresh && !over && (ret = avcodec_receive_frame(d->c, d->frame)) >= 0) {
        if (!(f = av_frame_alloc()))
            return AVERROR(ENOMEM);
        av_frame_move_ref(f, d->frame);
        if ((ret = av_fifo_write(waiting, &f, 1)) < 0) {
            av_frame_free(&f);
            return ret;
        }
    }
    if (!(fresh || over) || av_fifo_read(waiting, &f, 1) < 0)
        return ret;
    *bad += ret < 0 && ret != AVERROR(EAGAIN);
    av_frame_move_ref(d->frame, f);
    av_frame_free(&f);
    return 0;
}

/* Which packet lends its time to a picture whose own goes backwards, as it does at a cut: every one lends it once. */
typedef struct Loans {
    int64_t sent[256];                                            /* when the last packets are decoded */
    int64_t count, next;                                          /* how many there were, and the first one that lent nothing yet */
    int64_t last_pts, last_dts, odd_pts, odd_dts;
} Loans;

static void remember(Loans *l, int64_t dts)
{
    l->sent[l->count++ % (int)FF_ARRAY_ELEMS(l->sent)] = dts;
}

/* guess_correct_pts() of libavcodec. */
static int64_t best_time(Loans *l, const AVFrame *f)
{
    const int all = FF_ARRAY_ELEMS(l->sent);
    int64_t dts = f->pkt_dts;
    if (dts != AV_NOPTS_VALUE) {
        int64_t k = FFMAX(l->next, l->count - all), own = k;
        while (own < l->count && l->sent[own % all] != dts)
            own++;
        k = own < l->count ? own : k;
        dts = k < l->count ? l->sent[k % all] : AV_NOPTS_VALUE;
        l->next = k + 1;
    }
    if (dts != AV_NOPTS_VALUE) {
        l->odd_dts += dts <= l->last_dts;
        l->last_dts = dts;
    } else if (f->pts != AV_NOPTS_VALUE) {
        l->last_dts = f->pts;
    }
    if (f->pts != AV_NOPTS_VALUE) {
        l->odd_pts += f->pts <= l->last_pts;
        l->last_pts = f->pts;
    } else if (dts != AV_NOPTS_VALUE) {
        l->last_pts = dts;
    }
    return f->pts != AV_NOPTS_VALUE && (l->odd_pts <= l->odd_dts || dts == AV_NOPTS_VALUE) ? f->pts : dts;
}

EXPORT int sm_window(SmFile *f, const SmAsk *ask, AVBufferRef *card, void *state, SmTake take)
{
    static const int skips[] = {AVDISCARD_DEFAULT, AVDISCARD_NONREF, AVDISCARD_NONKEY};
    Pace p = {.shown = av_frame_alloc(), .lone = f->ic->nb_streams == 1, .until = av_gettime_relative() + ask->patience};
    Loans loans = {.last_pts = INT64_MIN, .last_dts = INT64_MIN};
    Clock x;
    AVStream *st;
    SmDecoder *d = NULL;
    SmChain *k = NULL;
    AVPacket *pkt = av_packet_alloc();
    AVFifo *waiting = av_fifo_alloc2(8, sizeof(AVFrame *), AV_FIFO_FLAG_AUTO_GROW);
    AVFrame *left;
    int64_t due = AV_NOPTS_VALUE;                                 /* when the next picture without a time is shown, once the file is over */
    int ret, over = 0, good = 0, bad = 0;                         /* over: 1 the file, 2 the decoder too, 3 the window is full */
    if (f->video < 0) {
        ret = AVERROR_STREAM_NOT_FOUND;
        goto end;
    }
    st = f->ic->streams[f->video];
    if (ask->start >= 0)
        sm_seek(f, ask->start);
    sm_only(f, f->video);
    x = clock_for(f, st, ask->start);
    /* ffmpeg 5.1 cannot tell the AV1 decoder to leave anything out. When only key pictures are wanted all others are a waste of time. */
    d = decoder_for(st->codecpar, st->time_base, ask->threads, card,
                    f->skip == 1 && st->codecpar->codec_id == AV_CODEC_ID_AV1 ? AVDISCARD_DEFAULT : skips[f->skip]);
    k = chain_new(ask->filters, ask->formats, 0, ask->start >= 0 ? FROM_ZERO : ask->length >= 0 ? FROM_ANY : 0, ask->length >= 0 ? ask->length : INT64_MAX);
    ret = !d ? AVERROR_DECODER_NOT_FOUND : !k || !pkt || !waiting || !p.shown ? AVERROR(ENOMEM) : 0;
    if (ret < 0)
        goto end;
    d->c->framerate = st->avg_frame_rate;
    k->tb = st->time_base;
    while (ret >= 0 && over < 2) {
        int64_t length;
        int first = 1;
        if ((ret = in_time(ask, &p)) < 0)
            break;
        if (!over && av_read_frame(f->ic, pkt) < 0) {
            over = 1;
            due = x.next;
        }
        if (!over) {
            if (pkt->stream_index != f->video || !pkt->size) {
                av_packet_unref(pkt);
                continue;
            }
            fix_times(f, st, &x, pkt);
            pkt->dts = x.now == AV_NOPTS_VALUE ? AV_NOPTS_VALUE : av_rescale_q(x.now, AV_TIME_BASE_Q, st->time_base);
            remember(&loans, pkt->dts);
        }
        length = lasts(d, st, over ? NULL : pkt);
        ret = avcodec_send_packet(d->c, over ? NULL : pkt);
        av_packet_unref(pkt);
        if (ret < 0 && ret != AVERROR_EOF) {
            bad++;
            ret = 0;
            if (!over) {
                pass(&x, length);
                continue;
            }
        }
        for (; over < 2; first = 0) {
            ret = receive(d, waiting, first, over, &bad);
            if (ret >= 0 || first || over)
                pass(&x, length);
            if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF) {
                over = ret == AVERROR_EOF ? 2 : over;
                ret = 0;
                break;
            }
            if (ret < 0) {
                bad++;
                ret = 0;
                continue;
            }
            good++;
            if ((ret = sm_decoder_settle(d, 0)) < 0)
                break;
            d->frame->time_base = st->time_base;
            d->frame->pts = d->c->codec_id == AV_CODEC_ID_HEVC ? best_time(&loans, d->frame) : d->frame->best_effort_timestamp;
            if (d->frame->pts == AV_NOPTS_VALUE) {
                d->frame->pts = av_rescale_q(due == AV_NOPTS_VALUE ? x.after : due, AV_TIME_BASE_Q, st->time_base);
                due = due == AV_NOPTS_VALUE || !length ? AV_NOPTS_VALUE : due + length;
            }
            show(&x, av_rescale_q(d->frame->pts, st->time_base, AV_TIME_BASE_Q) +
                     (d->frame->duration > 0 ? av_rescale_q(d->frame->duration, st->time_base, AV_TIME_BASE_Q) : length));
            if ((ret = chain_add(k, d->frame, 0)) < 0 || (ret = hand_on(k, &p, ask, state, take)) < 0)
                break;
            if (ret)
                over = 3;
        }
    }
    if (ret >= 0 && over == 2 && k->graph &&
        (ret = av_buffersrc_close(k->in, av_rescale_q(x.shown, AV_TIME_BASE_Q, st->time_base), 0)) >= 0)
        ret = hand_on(k, &p, ask, state, take);
    if (ret >= 0 && bad > 2.0 / 3 * (good + bad))
        ret = AVERROR_INVALIDDATA;
end:
    while (waiting && av_fifo_read(waiting, &left, 1) >= 0)
        av_frame_free(&left);
    av_fifo_freep2(&waiting);
    av_packet_free(&pkt);
    av_frame_free(&p.shown);
    sm_chain_free(k);
    sm_decoder_free(d);
    return ret == AVERROR_EXIT ? 0 : FFMIN(ret, 0);
}
