#pragma once
#include <glib.h>

#define OVERLAY_MAX_LINE (128U * 1024U)
typedef enum { MSG_INVALID, MSG_PARTIAL, MSG_WAIT, MSG_SUCCESS, MSG_FALLBACK, MSG_LEVEL, MSG_ERROR, MSG_CLEAR } Message;
/* Consumes a single framed line; never logs or interpolates user text.
 * For MSG_PARTIAL, *text is allocated (caller frees). */
Message overlay_decode(const guint8 *data, gsize size, gchar **text, guint *level);
