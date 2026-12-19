#include "protocol.h"
#include <string.h>

int main(void) {
    struct { const char *s; Message m; const char *result; } cases[] = {
        {"P\te4bda0e5a5bd20576f726c64", MSG_PARTIAL, "你好 World"},
        {"P\t3c623e", MSG_PARTIAL, "<b>"}, {"P\t", MSG_PARTIAL, ""},
        {"S\te4bda0", MSG_SUCCESS, "你"}, {"F\t61", MSG_FALLBACK, "a"},
        {"L\t0", MSG_LEVEL, NULL}, {"L\t101", MSG_INVALID, NULL},
        {"L\t-1", MSG_INVALID, NULL}, {"E", MSG_ERROR, NULL}, {"W", MSG_WAIT, NULL}, {"C", MSG_CLEAR, NULL},
        {"P\t00", MSG_INVALID, NULL}, {"P\ta", MSG_INVALID, NULL}, {"P\tC0", MSG_INVALID, NULL},
        {"P\tc0af", MSG_INVALID, NULL}, {"C\tx", MSG_INVALID, NULL}, {"", MSG_INVALID, NULL},
    };
    for (guint i = 0; i < G_N_ELEMENTS(cases); i++) {
        gchar *s; guint level;
        g_assert_cmpint(overlay_decode((const guint8 *)cases[i].s, strlen(cases[i].s), &s, &level),
            ==, cases[i].m);
        g_assert_cmpstr(s, ==, cases[i].result);
        g_free(s);
    }
    gchar *s; guint level;
    g_assert_cmpint(overlay_decode(NULL, OVERLAY_MAX_LINE + 1, &s, &level), ==, MSG_INVALID);
    g_assert_cmpint(overlay_decode((const guint8 *)"L\t100", 5, &s, &level), ==, MSG_LEVEL);
    g_assert_cmpuint(level, ==, 100);
    return 0;
}
