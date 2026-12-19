#include "protocol.h"
#include <gtk/gtk.h>
#include <gdk/gdkwayland.h>
#include <gtk-layer-shell.h>
#include <glib-unix.h>
#include <unistd.h>
#include <errno.h>
#include <fcntl.h>
#include <string.h>
#include <math.h>

typedef struct {
    GtkWidget *window, *title, *label, *wave, *revealer, *spinner, *mic;
    GByteArray *line;
    guint error_timer;
    int width;
    guint levels[32];
    gboolean icons, waveform, animations;
    Message state;
} View;

/* Called on realize, before map: set an explicitly empty input region.
 * Combined with keyboard-mode NONE this surface never intercepts interaction. */
static void pass_through(GtkWidget *widget, gpointer ignored) {
    (void)ignored;
    GdkWindow *w = gtk_widget_get_window(widget);
    cairo_region_t *empty = cairo_region_create();
    gdk_window_input_shape_combine_region(w, empty, 0, 0);
    cairo_region_destroy(empty);
    gdk_window_set_pass_through(w, TRUE);
}
static gboolean dismiss(gpointer data) {
    View *v = data;
    v->error_timer = 0;
    gtk_revealer_set_reveal_child(GTK_REVEALER(v->revealer), FALSE);
    gtk_widget_hide(v->window);
    gtk_label_set_text(GTK_LABEL(v->label), "");
    return G_SOURCE_REMOVE;
}
static void size_to_output(View *v) {
    GdkDisplay *display = gtk_widget_get_display(v->window);
    GdkMonitor *m = gtk_widget_get_realized(v->window)
        ? gdk_display_get_monitor_at_window(display, gtk_widget_get_window(v->window))
        : gdk_display_get_primary_monitor(display);
    if (!m && gdk_display_get_n_monitors(display) > 0) m = gdk_display_get_monitor(display, 0);
    int width = v->width;
    if (m) {
        GdkRectangle rect;
        gdk_monitor_get_geometry(m, &rect);
        width = MIN(width, MAX(1, rect.width - 32));
    }
    gtk_widget_set_size_request(v->window, width, -1);
    gtk_window_resize(GTK_WINDOW(v->window), width, 1);
}
static gboolean draw_wave(GtkWidget *area, cairo_t *cr, gpointer data) {
    View *v = data;
    int width = gtk_widget_get_allocated_width(area), height = gtk_widget_get_allocated_height(area);
    GdkRGBA color;
    gtk_style_context_get_color(gtk_widget_get_style_context(area), GTK_STATE_FLAG_NORMAL, &color);
    gdk_cairo_set_source_rgba(cr, &color);
    double step = (double)width / G_N_ELEMENTS(v->levels);
    for (guint i = 0; i < G_N_ELEMENTS(v->levels); ++i) {
        double h = MAX(1.0, (height - 1) * v->levels[i] / 100.0);
        cairo_rectangle(cr, i * step, (height - h) / 2, MAX(1, step - 1.5), h);
    }
    cairo_fill(cr);
    return FALSE;
}
static const char *title(const View *v, Message type) {
    switch (type) {
    case MSG_WAIT: return v->icons ? "◌   正在精校…" : "正在精校…";
    case MSG_SUCCESS: return v->icons ? "✓   已输入" : "已输入";
    case MSG_FALLBACK: return v->icons ? "↩   已使用本地结果" : "已使用本地结果";
    default: return "本地识别中";
    }
}
static void update(View *v, Message type, const char *text, guint level) {
    if (type == MSG_LEVEL && (v->state == MSG_WAIT || v->state == MSG_SUCCESS ||
        v->state == MSG_FALLBACK || v->state == MSG_ERROR)) return;
    if (type != MSG_LEVEL) v->state = type;
    if (v->error_timer) {
        g_source_remove(v->error_timer);
        v->error_timer = 0;
    }
    if (type == MSG_LEVEL) {
        memmove(v->levels, v->levels + 1, sizeof(v->levels) - sizeof(v->levels[0]));
        v->levels[G_N_ELEMENTS(v->levels) - 1] = level;
        gtk_widget_queue_draw(v->wave);
        if (gtk_widget_get_visible(v->window)) return;
    }
    gtk_label_set_text(GTK_LABEL(v->title), title(v, type));
    if (type == MSG_PARTIAL || type == MSG_SUCCESS || type == MSG_FALLBACK) {
        /* Preserve the latest words instead of truncating the end of a dictation.
         * Clamp the layout cost even for extremely long transcripts. */
        const gchar *end = text + strlen(text), *tail = end;
        for (int i = 0; i < 180 && tail > text; ++i) tail = g_utf8_prev_char(tail);
        while (tail < end && g_utf8_get_char(tail) == '\n') tail++;
        gchar *display = tail == text ? g_strdup(text) : g_strconcat("…", tail, NULL);
        gtk_label_set_text(GTK_LABEL(v->label), display);  /* plain text, never markup */
        g_free(display);
        if (type != MSG_PARTIAL) v->error_timer = g_timeout_add(900, dismiss, v);
    } else if (type == MSG_ERROR) {
        gtk_label_set_text(GTK_LABEL(v->title), "本地识别");
        gtk_label_set_text(GTK_LABEL(v->label), "精校不可用");
        v->error_timer = g_timeout_add(1300, dismiss, v);
    }
    size_to_output(v);
    gtk_widget_show_all(v->window);
    gboolean listening = type == MSG_PARTIAL || type == MSG_LEVEL;
    gtk_widget_set_visible(v->wave, listening && v->waveform);
    gtk_widget_set_visible(v->mic, listening && v->icons);
    gtk_widget_set_visible(v->spinner, type == MSG_WAIT && v->animations);
    if (type == MSG_WAIT && v->animations) gtk_spinner_start(GTK_SPINNER(v->spinner));
    else gtk_spinner_stop(GTK_SPINNER(v->spinner));
    gtk_revealer_set_reveal_child(GTK_REVEALER(v->revealer), TRUE);
}
static gboolean stop(View *v) {
    gtk_widget_hide(v->window);
    gtk_main_quit();
    return G_SOURCE_REMOVE;
}
static gboolean stdin_ready(gint fd, GIOCondition cond, gpointer data) {
    View *v = data;
    if (cond & (G_IO_ERR | G_IO_NVAL)) return stop(v);
    guint8 buf[8192];
    /* Bounded per-turn read so floods cannot starve the compositor. */
    for (int turn = 0; turn < 8; ++turn) {
        ssize_t nr = read(fd, buf, sizeof(buf));
        if (nr == 0) return stop(v);
        if (nr < 0) {
            if (errno == EINTR) continue;
            return (errno == EAGAIN && !(cond & G_IO_HUP)) ? G_SOURCE_CONTINUE : stop(v);
        }
        for (ssize_t i = 0; i < nr; ++i) {
            if (buf[i] == '\n') {
                gchar *text; guint level;
                Message msg = overlay_decode(v->line->data, v->line->len, &text, &level);
                g_byte_array_set_size(v->line, 0);
                if (msg == MSG_CLEAR || msg == MSG_INVALID) return stop(v);
                update(v, msg, text, level);
                g_free(text);
            } else {
                if (v->line->len >= OVERLAY_MAX_LINE) return stop(v);
                g_byte_array_append(v->line, &buf[i], 1);
            }
        }
    }
    return G_SOURCE_CONTINUE;
}
int main(int argc, char **argv) {
    gint width = 680, margin = 72, font_size = 17, max_lines = 3;
    gdouble opacity = .92;
    gboolean no_icons = FALSE, no_animation = FALSE, no_waveform = FALSE;
    gchar *theme = NULL;
    gchar *position = NULL;
    GOptionEntry opts[] = {
        {"width", 0, 0, G_OPTION_ARG_INT, &width, "Preferred width in logical pixels", "PX"},
        {"margin", 0, 0, G_OPTION_ARG_INT, &margin, "Top/bottom margin in logical pixels", "PX"},
        {"font-size", 0, 0, G_OPTION_ARG_INT, &font_size, "Transcript font size in logical pixels", "PX"},
        {"position", 0, 0, G_OPTION_ARG_STRING, &position, "Anchor: bottom-center (default) or top-center", "POSITION"},
        {"max-lines", 0, 0, G_OPTION_ARG_INT, &max_lines, "Transcript line limit", "N"},
        {"opacity", 0, 0, G_OPTION_ARG_DOUBLE, &opacity, "Background opacity (0.35–1.0)", "A"},
        {"no-waveform", 0, 0, G_OPTION_ARG_NONE, &no_waveform, "Hide microphone level waveform", NULL},
        {"theme", 0, 0, G_OPTION_ARG_STRING, &theme, "Theme: system (default), dark or light", "THEME"},
        {"no-icons", 0, 0, G_OPTION_ARG_NONE, &no_icons, "Omit state icons", NULL},
        {"no-animation", 0, 0, G_OPTION_ARG_NONE, &no_animation, "Disable transition", NULL},
        {NULL}
    };
    GOptionContext *options = g_option_context_new("- private Wayland preview");
    g_option_context_add_main_entries(options, opts, NULL);
    gboolean ok = g_option_context_parse(options, &argc, &argv, NULL);
    g_option_context_free(options);
    if (!ok || argc != 1 || width < 120 || width > 4096 || margin < 0 || margin > 1000 ||
        font_size < 8 || font_size > 72 || max_lines < 1 || max_lines > 8 ||
        !isfinite(opacity) || opacity < .35 || opacity > 1.0 ||
        (theme && strcmp(theme, "system") && strcmp(theme, "auto") && strcmp(theme, "light") && strcmp(theme, "dark")) ||
        (position && strcmp(position, "top-center") && strcmp(position, "bottom-center"))) return 2;
    gboolean top = position && !strcmp(position, "top-center");
    g_free(position);
    gdk_set_allowed_backends("wayland");
    if (!gtk_init_check(NULL, NULL) || !GDK_IS_WAYLAND_DISPLAY(gdk_display_get_default())
        || !gtk_layer_is_supported()) return 3; /* Never fall back to an ordinary window. */
    int flags = fcntl(STDIN_FILENO, F_GETFL, 0);
    if (flags < 0 || fcntl(STDIN_FILENO, F_SETFL, flags | O_NONBLOCK) < 0) return 4;
    View v = {.width = width, .icons = !no_icons, .waveform = !no_waveform, .animations = !no_animation};
    v.line = g_byte_array_new();
    v.window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    GtkWindow *win = GTK_WINDOW(v.window);
    gtk_window_set_decorated(win, FALSE);
    gtk_window_set_accept_focus(win, FALSE);
    gtk_window_set_focus_on_map(win, FALSE);
    gtk_window_set_skip_taskbar_hint(win, TRUE);
    gtk_window_set_skip_pager_hint(win, TRUE);
    gtk_layer_init_for_window(win);
    gtk_layer_set_namespace(win, "voxtype-hybrid-preview");
    gtk_layer_set_layer(win, GTK_LAYER_SHELL_LAYER_OVERLAY);
    gtk_layer_set_keyboard_mode(win, GTK_LAYER_SHELL_KEYBOARD_MODE_NONE);
    GtkLayerShellEdge edge = top ? GTK_LAYER_SHELL_EDGE_TOP : GTK_LAYER_SHELL_EDGE_BOTTOM;
    gtk_layer_set_anchor(win, edge, TRUE);
    gtk_layer_set_margin(win, edge, margin);
    gtk_layer_set_exclusive_zone(win, 0);
    g_signal_connect(v.window, "realize", G_CALLBACK(pass_through), NULL);
    GdkVisual *visual = gdk_screen_get_rgba_visual(gtk_widget_get_screen(v.window));
    if (visual) gtk_widget_set_visual(v.window, visual);
    GtkWidget *frame = gtk_box_new(GTK_ORIENTATION_VERTICAL, 4);
    gtk_widget_set_name(frame, "preview");
    v.revealer = gtk_revealer_new();
    gtk_revealer_set_transition_type(GTK_REVEALER(v.revealer), no_animation
        ? GTK_REVEALER_TRANSITION_TYPE_NONE : GTK_REVEALER_TRANSITION_TYPE_CROSSFADE);
    gtk_revealer_set_transition_duration(GTK_REVEALER(v.revealer), 180);
    gtk_container_add(GTK_CONTAINER(win), v.revealer);
    gtk_container_add(GTK_CONTAINER(v.revealer), frame);
    v.title = gtk_label_new(NULL);
    v.label = gtk_label_new(NULL);
    gtk_widget_set_name(v.title, "state");
    gtk_widget_set_name(v.label, "transcript");
    gtk_label_set_xalign(GTK_LABEL(v.title), 0);
    gtk_label_set_xalign(GTK_LABEL(v.label), 0);
    gtk_label_set_line_wrap(GTK_LABEL(v.label), TRUE);
    gtk_label_set_line_wrap_mode(GTK_LABEL(v.label), PANGO_WRAP_WORD_CHAR);
    gtk_label_set_ellipsize(GTK_LABEL(v.label), PANGO_ELLIPSIZE_START);
    gtk_label_set_lines(GTK_LABEL(v.label), max_lines);
    gtk_label_set_max_width_chars(GTK_LABEL(v.label), 1); /* constrain to allocation, not text length */
    GtkWidget *header = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    v.wave = gtk_drawing_area_new();
    gtk_widget_set_name(v.wave, "wave");
    gtk_widget_set_size_request(v.wave, 95, 17);
    g_signal_connect(v.wave, "draw", G_CALLBACK(draw_wave), &v);
    gtk_box_pack_start(GTK_BOX(frame), header, FALSE, FALSE, 0);
    v.mic = gtk_image_new_from_icon_name("audio-input-microphone-symbolic", GTK_ICON_SIZE_MENU);
    v.spinner = gtk_spinner_new();
    gtk_box_pack_start(GTK_BOX(header), v.mic, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(header), v.spinner, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(header), v.title, FALSE, FALSE, 0);
    gtk_box_pack_end(GTK_BOX(header), v.wave, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(frame), v.label, TRUE, TRUE, 0);
    /* Use the GTK palette directly by default, respecting Plasma GTK integration. */
    gboolean light = theme && !strcmp(theme, "light"), dark = theme && !strcmp(theme, "dark");
    const char *bg = light ? "#fafbfe" : dark ? "#141824" : "@theme_bg_color";
    const char *fg = light ? "#152335" : dark ? "#ffffff" : "@theme_fg_color";
    const char *accent = light ? "#155d58" : dark ? "#9bdacc" : "@theme_fg_color";
    gchar alpha[G_ASCII_DTOSTR_BUF_SIZE];
    g_ascii_dtostr(alpha, sizeof(alpha), opacity);
    gchar *css = g_strdup_printf("window { background: transparent; } "
        "#preview {background: alpha(%s,%s); border: 1px solid alpha(%s,.5); "
        "border-radius: 22px; box-shadow: inset 0 -1px 3px rgba(0,0,0,.12); padding: 10px 17px;} "
        "#state, #wave {color: %s; font: bold 10pt Sans;} "
        "#transcript {color: %s; font: %dpx Sans;}", bg, alpha, fg, accent, fg, font_size);
    g_free(theme);
    GtkCssProvider *provider = gtk_css_provider_new();
    gtk_css_provider_load_from_data(provider, css, -1, NULL);
    gtk_style_context_add_provider_for_screen(gtk_widget_get_screen(v.window),
        GTK_STYLE_PROVIDER(provider), GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
    g_object_unref(provider);
    g_free(css);
    g_unix_fd_add(STDIN_FILENO, G_IO_IN | G_IO_HUP | G_IO_ERR | G_IO_NVAL, stdin_ready, &v);
    gtk_main();
    if (v.error_timer) g_source_remove(v.error_timer);
    gtk_widget_destroy(v.window);
    g_byte_array_unref(v.line);
    return 0;
}
