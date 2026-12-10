// Aqua DE ScreenCast 消费探针。
//
// 只做一件事：连到 niri 导出的 ScreenCast 视频 node，等 PipeWire 协商出
// 格式，收若干帧并打印帧数 / 字节数。它不依赖 portal，也不改 niri；
// 由 `aqua-portal-probe screencast <timeout> capture` 在会话还活着时调用。
//
// 构建（构建机 trixie chroot，libpipewire-0.3-dev 已由 niri 的
// xdp-gnome-screencast 依赖装上）：
//   cc -O2 -Wall -Wextra -o aqua-cast-probe tools/aqua-cast-probe.c
//      $(pkg-config --cflags --libs libpipewire-0.3)
//
// 用法：
//   aqua-cast-probe <node-id> [seconds] [portal-fd]
//
// 第三个参数存在时，用 pw_context_connect_fd 走 portal 交出来的 fd；
// 省略时才走默认 PipeWire socket。
//
// 退出码：收到至少 1 帧为 0；协商失败 / 超时 0 帧为 1；参数错误为 2。

#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include <spa/param/video/raw.h>
#include <spa/utils/defs.h>

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

struct cast_probe {
    struct pw_main_loop *loop;
    struct pw_stream *stream;
    struct spa_hook stream_listener;
    struct spa_source *timer;
    int frames;
    int dma_frames;
    int shm_frames;
    uint64_t bytes;
    int width;
    int height;
    uint32_t format;
};

static void on_process(void *userdata)
{
    struct cast_probe *probe = userdata;
    struct pw_buffer *buffer;
    struct spa_buffer *spa_buffer;
    uint32_t size = 0;
    uint32_t type = 0;
    uint32_t maxsize = 0;
    int32_t stride = 0;

    if ((buffer = pw_stream_dequeue_buffer(probe->stream)) == NULL)
        return;

    spa_buffer = buffer->buffer;
    if (spa_buffer != NULL && spa_buffer->n_datas > 0) {
        struct spa_data *data = &spa_buffer->datas[0];
        type = data->type;
        maxsize = data->maxsize;
        if (data->chunk != NULL) {
            size = data->chunk->size;
            stride = data->chunk->stride;
        }
    }

    probe->frames++;
    // DMA-BUF 的 maxsize 按协议允许是 1（niri 的 DmaBuf 分支就设 1），
    // 不能拿它当像素字节数；MemFd 的 size 才有意义。
    if (type == SPA_DATA_DmaBuf) {
        probe->dma_frames++;
    } else {
        probe->shm_frames++;
        probe->bytes += size;
    }
    if (probe->frames <= 3)
        fprintf(stderr,
                "frame %d type=%u maxsize=%u chunk-size=%u stride=%d\n",
                probe->frames, type, maxsize, size, stride);

    pw_stream_queue_buffer(probe->stream, buffer);

    if (probe->frames >= 60)
        pw_main_loop_quit(probe->loop);
}

static void on_state_changed(void *userdata, enum pw_stream_state old,
                             enum pw_stream_state state, const char *error)
{
    struct cast_probe *probe = userdata;

    fprintf(stderr, "stream state %s -> %s", pw_stream_state_as_string(old),
            pw_stream_state_as_string(state));
    if (error != NULL)
        fprintf(stderr, " error=%s", error);
    fputc('\n', stderr);

    if (state == PW_STREAM_STATE_ERROR)
        pw_main_loop_quit(probe->loop);
}

static void on_param_changed(void *userdata, uint32_t id,
                             const struct spa_pod *param)
{
    struct cast_probe *probe = userdata;
    struct spa_video_info_raw raw;
    uint32_t media_type;
    uint32_t media_subtype;

    if (id != SPA_PARAM_Format || param == NULL)
        return;

    if (spa_format_parse(param, &media_type, &media_subtype) < 0)
        return;
    if (media_type != SPA_MEDIA_TYPE_video ||
        media_subtype != SPA_MEDIA_SUBTYPE_raw)
        return;
    if (spa_format_video_raw_parse(param, &raw) < 0)
        return;

    probe->width = (int)raw.size.width;
    probe->height = (int)raw.size.height;
    probe->format = raw.format;
    fprintf(stderr, "format %dx%d spa-format=%u\n", probe->width,
            probe->height, probe->format);
}

static const struct pw_stream_events stream_events = {
    PW_VERSION_STREAM_EVENTS,
    .state_changed = on_state_changed,
    .param_changed = on_param_changed,
    .process = on_process,
};

static void on_timeout(void *userdata, uint64_t expirations)
{
    struct cast_probe *probe = userdata;

    (void)expirations;
    fprintf(stderr, "timeout after %d frame(s)\n", probe->frames);
    pw_main_loop_quit(probe->loop);
}

int main(int argc, char **argv)
{
    struct cast_probe probe = {0};
    struct pw_context *context = NULL;
    struct pw_core *core = NULL;
    struct pw_properties *props = NULL;
    struct pw_loop *loop;
    struct timespec timeout;
    uint32_t node_id;
    int seconds;
    int portal_fd = -1;
    int result = 1;

    if (argc < 2) {
        fprintf(stderr, "usage: %s <node-id> [seconds] [portal-fd]\n", argv[0]);
        return 2;
    }

    node_id = (uint32_t)strtoul(argv[1], NULL, 10);
    seconds = argc > 2 ? atoi(argv[2]) : 5;
    if (seconds <= 0)
        seconds = 5;
    if (argc > 3)
        portal_fd = atoi(argv[3]);

    pw_init(&argc, &argv);

    probe.loop = pw_main_loop_new(NULL);
    if (probe.loop == NULL) {
        fprintf(stderr, "pw_main_loop_new failed\n");
        goto out;
    }

    context = pw_context_new(pw_main_loop_get_loop(probe.loop), NULL, 0);
    if (context == NULL) {
        fprintf(stderr, "pw_context_new failed\n");
        goto out;
    }

    if (portal_fd >= 0) {
        core = pw_context_connect_fd(context, portal_fd, NULL, 0);
        fprintf(stderr, "transport=portal-fd fd=%d\n", portal_fd);
    } else {
        core = pw_context_connect(context, NULL, 0);
        fprintf(stderr, "transport=default-socket\n");
    }
    if (core == NULL) {
        fprintf(stderr, "PipeWire connect failed\n");
        goto out;
    }

    props = pw_properties_new(PW_KEY_MEDIA_TYPE, "Video",
                              PW_KEY_MEDIA_CATEGORY, "Capture",
                              PW_KEY_MEDIA_ROLE, "Screen", NULL);
    if (props == NULL) {
        fprintf(stderr, "pw_properties_new failed\n");
        goto out;
    }

    probe.stream = pw_stream_new(core, "aqua-cast-probe", props);
    props = NULL; // stream 接管
    if (probe.stream == NULL) {
        fprintf(stderr, "pw_stream_new failed\n");
        goto out;
    }

    pw_stream_add_listener(probe.stream, &probe.stream_listener, &stream_events,
                           &probe);

    if (pw_stream_connect(probe.stream, PW_DIRECTION_INPUT, node_id,
                          PW_STREAM_FLAG_AUTOCONNECT |
                              PW_STREAM_FLAG_MAP_BUFFERS,
                          NULL, 0) < 0) {
        fprintf(stderr, "pw_stream_connect node=%u failed\n", node_id);
        goto out;
    }

    loop = pw_main_loop_get_loop(probe.loop);
    probe.timer = pw_loop_add_timer(loop, on_timeout, &probe);
    if (probe.timer == NULL) {
        fprintf(stderr, "pw_loop_add_timer failed\n");
        goto out;
    }
    timeout.tv_sec = seconds;
    timeout.tv_nsec = 0;
    pw_loop_update_timer(loop, probe.timer, &timeout, NULL, false);

    fprintf(stderr, "connecting node=%u timeout=%ds\n", node_id, seconds);
    pw_main_loop_run(probe.loop);

    fprintf(stdout, "frames=%d dma=%d shm=%d bytes=%llu size=%dx%d\n",
            probe.frames, probe.dma_frames, probe.shm_frames,
            (unsigned long long)probe.bytes, probe.width, probe.height);
    result = probe.frames > 0 ? 0 : 1;

out:
    if (probe.stream != NULL)
        pw_stream_destroy(probe.stream);
    if (props != NULL)
        pw_properties_free(props);
    if (core != NULL)
        pw_core_disconnect(core);
    if (context != NULL)
        pw_context_destroy(context);
    if (probe.loop != NULL)
        pw_main_loop_destroy(probe.loop);
    pw_deinit();
    return result;
}
