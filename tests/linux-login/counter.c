// Runs only in tester's desktop. Count delivered X key-downs, including queued ones.
#include <gtk/gtk.h>
#include <stdio.h>

static gint64 started, first_focus, first_key;
static unsigned hits;
static GtkWidget *window;

static gboolean report(gpointer unused) {
    (void)unused;
    char state[256];
    g_snprintf(state,sizeof state,"%u %lld %lld %lld %d %lld\n",hits,
               (long long)started,(long long)first_focus,(long long)first_key,
               gtk_window_is_active(GTK_WINDOW(window)),(long long)g_get_monotonic_time());
    if (!g_file_set_contents("/home/tester/.count",state,-1,NULL)) g_error("write count");
    return G_SOURCE_CONTINUE;
}
static void focus(GtkWindow *w,GParamSpec *p,gpointer unused) {
    (void)p; (void)unused;
    first_focus=gtk_window_is_active(w) ? g_get_monotonic_time() : 0;
    report(NULL);
}
static gboolean key(GtkWidget *w,GdkEventKey *ev,gpointer unused) {
    (void)w; (void)unused;
    (void)ev;
    if (!hits++) first_key=g_get_monotonic_time();
    return TRUE;
}
int main(int argc,char **argv) {
    started=g_get_monotonic_time();
    gtk_init(&argc,&argv);
    window=gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window),"Sign-in transition counter");
    g_signal_connect(window,"notify::is-active",G_CALLBACK(focus),NULL);
    g_signal_connect(window,"key-press-event",G_CALLBACK(key),NULL);
    gtk_window_fullscreen(GTK_WINDOW(window));
    gtk_widget_show_all(window);
    gtk_window_present(GTK_WINDOW(window));
    g_timeout_add(100,report,NULL);
    gtk_main();
    return 0;
}
