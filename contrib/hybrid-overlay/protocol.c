#include "protocol.h"
static int nibble(guint8 c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    return -1;
}

Message overlay_decode(const guint8 *data, gsize size, gchar **text, guint *level) {
    *level = 0;
    *text = NULL;
    if (size == 1) {
        if (*data == 'C') return MSG_CLEAR;
        if (*data == 'W') return MSG_WAIT;
        if (*data == 'E') return MSG_ERROR;
    }
    if (size < 2 || size > OVERLAY_MAX_LINE || data[1] != '\t') return MSG_INVALID;
    if (data[0] == 'L') {
        if (size < 3 || size > 5) return MSG_INVALID;
        guint val = 0;
        for (gsize i = 2; i < size; ++i) {
            if (data[i] < '0' || data[i] > '9') return MSG_INVALID;
            val = val * 10 + data[i] - '0';
        }
        if (val > 100) return MSG_INVALID;
        *level = val;
        return MSG_LEVEL;
    }
    if (size % 2 || (data[0] != 'P' && data[0] != 'S' && data[0] != 'F')) return MSG_INVALID;
    gsize n = (size - 2) / 2;
    gchar *out = g_malloc(n + 1);
    for (gsize i = 0; i < n; ++i) {
        int hi = nibble(data[2 + i * 2]), lo = nibble(data[3 + i * 2]);
        if (hi < 0 || lo < 0 || !(hi | lo)) goto invalid;
        out[i] = (gchar)((hi << 4) | lo);
    }
    out[n] = '\0';
    if (!g_utf8_validate(out, n, NULL)) goto invalid;
    *text = out;
    return data[0] == 'P' ? MSG_PARTIAL : data[0] == 'S' ? MSG_SUCCESS : MSG_FALLBACK;
invalid:
    g_free(out);
    return MSG_INVALID;
}
