#include "gate.h"
#include "restrict.h"
#include <linux/capability.h>
#include <linux/uinput.h>
#include <xkbcommon/xkbcommon.h>

// Called only between fork and exec. No allocation or NSS here.
int drop_rights(unsigned uid, unsigned gid, bool fetch) {
    unsigned bit = fetch ? 1u<<CAP_SYS_ADMIN : 0;
    struct __user_cap_header_struct head = {_LINUX_CAPABILITY_VERSION_3,0};
    struct __user_cap_data_struct caps[2] = {{bit,bit,bit},{0}};
    for (int i=0; i<=CAP_LAST_CAP; i++) {
        if (fetch && i == CAP_SYS_ADMIN) continue;
        if (prctl(PR_CAPBSET_DROP,i,0,0,0) && errno != EINVAL) return -1;
    }
    if (prctl(PR_SET_NO_NEW_PRIVS,1,0,0,0) || prctl(PR_SET_KEEPCAPS,1,0,0,0) ||
        syscall(SYS_setgroups,0,NULL) || syscall(SYS_setgid,gid) || syscall(SYS_setuid,uid) ||
        syscall(SYS_capset,&head,caps)) return -1;
    return fetch ? prctl(PR_CAP_AMBIENT,PR_CAP_AMBIENT_RAISE,CAP_SYS_ADMIN,0,0) : 0;
}

// IdleHint and other unrelated seat properties mustn't interrupt typing.
static bool active_changed(sd_bus_message *m) {
    const char *name;
    if (sd_bus_message_skip(m,"s") < 0 || sd_bus_message_enter_container(m,'a',"{sv}") <= 0) return true;
    int r;
    while ((r = sd_bus_message_enter_container(m,'e',"sv")) > 0) {
        if (sd_bus_message_read(m,"s",&name) <= 0 || !strcmp(name,"ActiveSession") ||
            sd_bus_message_skip(m,"v") < 0 || sd_bus_message_exit_container(m) < 0) return true;
    }
    if (r < 0 || sd_bus_message_exit_container(m) < 0 || sd_bus_message_enter_container(m,'a',"s") <= 0) return true;
    while ((r = sd_bus_message_read(m,"s",&name)) > 0)
        if (!strcmp(name,"ActiveSession")) return true;
    return r < 0;
}

static bool switched;
static int changed(sd_bus_message *m, void *data, sd_bus_error *e) {
    (void)data; (void)e;
    if (active_changed(m)) switched = true;
    return 1;
}

int watch_seat(void) {
    if (sd_bus_open_system(&bus) < 0 || sd_bus_set_method_call_timeout(bus,100000) < 0) return -1;
    return sd_bus_match_signal(bus,NULL,LOGIN,SEAT,"org.freedesktop.DBus.Properties","PropertiesChanged",changed,NULL);
}

int wait_seat(unsigned ms) {
    if (!switched && (sd_bus_wait(bus,(uint64_t)ms*1000) < 0 || sd_bus_process(bus,NULL)<0)) return -1;
    bool result = switched;
    switched = false;
    return result;
}

bool current(const char *first, char path[256]) {
    return greeter(first,path);
}

int restrict_child(int door) {
    return confine(door);
}

int locale_property(const char *property, char value[256]) {
    char *text = NULL;
    if (sd_bus_get_property_string(bus,"org.freedesktop.locale1","/org/freedesktop/locale1",
        "org.freedesktop.locale1",property,NULL,&text) < 0) return -1;
    int n = snprintf(value,256,"%s",text);
    free(text);
    return n < 0 || n >= 256 ? -1 : 0;
}

// Ordinary physical character keys only. Advertise no accelerators.
static bool character(unsigned k) {
    return (k>=KEY_1 && k<=KEY_EQUAL) || (k>=KEY_Q && k<=KEY_RIGHTBRACE) ||
           (k>=KEY_A && k<=KEY_GRAVE) || (k>=KEY_BACKSLASH && k<=KEY_SLASH) ||
           k==KEY_SPACE || k==KEY_102ND;
}

int keyboard(int fd) {
    struct uinput_setup setup = {.id={.bustype=BUS_USB,.vendor=1,.product=1},.name="Laminar sign-in"};
    unsigned keys[] = {KEY_ENTER,KEY_TAB,KEY_ESC,KEY_BACKSPACE,KEY_DELETE,
                       KEY_LEFT,KEY_RIGHT,KEY_UP,KEY_DOWN,KEY_LEFTSHIFT,KEY_RIGHTALT};
    if (ioctl(fd,UI_SET_EVBIT,EV_KEY) || ioctl(fd,UI_SET_EVBIT,EV_LED) ||
        ioctl(fd,UI_SET_LEDBIT,LED_CAPSL)) return -1;
    for (unsigned i=0; i<sizeof keys/sizeof *keys; i++)
        if (ioctl(fd,UI_SET_KEYBIT,keys[i])) return -1;
    for (unsigned k=1; k<=KEY_102ND; k++)
        if (character(k) && ioctl(fd,UI_SET_KEYBIT,k)) return -1;
    if (ioctl(fd,UI_DEV_SETUP,&setup) || ioctl(fd,UI_DEV_CREATE)) return -1;
    return 0;
}

int caps_lock(int fd) {
    static int caps;
    struct input_event events[16];
    for (;;) {
        ssize_t n = read(fd,events,sizeof events);
        if (n<0 && errno==EAGAIN) return caps;
        if (n<=0 || n%sizeof *events) return -1;
        for (unsigned i=0; i<n/sizeof *events; i++) {
            struct input_event e = events[i];
            if (e.type==EV_SYN && e.code==SYN_DROPPED) return -1;
            if (e.type==EV_LED && e.code==LED_CAPSL) caps = e.value != 0;
        }
    }
}

// Ask the state what the actual modifier keys do, including the level-three key.
int keymap(const char *layout, const char *variant, const char *model, const char *options,
           uint32_t symbols[4][128]) {
    struct xkb_rule_names names = {.layout=layout,.variant=variant,.model=model,.options=options};
    struct xkb_context *ctx = xkb_context_new(XKB_CONTEXT_NO_ENVIRONMENT_NAMES);
    if (!ctx) return -1;
    struct xkb_keymap *map = xkb_keymap_new_from_names(ctx,&names,0);
    xkb_context_unref(ctx);
    if (!map) return -1;
    for (unsigned level=0; level<4; level++) {
        struct xkb_state *s = xkb_state_new(map);
        if (!s) { xkb_keymap_unref(map); return -1; }
        if (level&1) xkb_state_update_key(s,KEY_LEFTSHIFT+8,XKB_KEY_DOWN);
        if (level&2) {
            if (xkb_state_key_get_one_sym(s,KEY_RIGHTALT+8) != XKB_KEY_ISO_Level3_Shift) {
                xkb_state_unref(s);
                continue;
            }
            xkb_state_update_key(s,KEY_RIGHTALT+8,XKB_KEY_DOWN);
        }
        for (unsigned k=1; k<=KEY_102ND; k++) {
            if (!character(k)) continue;
            xkb_keysym_t sym = xkb_state_key_get_one_sym(s,k+8);
            if (sym >= XKB_KEY_dead_grave && sym <= 0xfe9f) continue;
            symbols[level][k] = xkb_keysym_to_utf32(sym);
        }
        xkb_state_unref(s);
    }
    xkb_keymap_unref(map);
    return 0;
}

bool stroke(int fd, unsigned code, unsigned level) {
    struct input_event events[8] = {0};
    int n = 0;
#define KEY(k,v) events[n++] = (struct input_event){.type=EV_KEY,.code=k,.value=v}
    if (level&1) KEY(KEY_LEFTSHIFT,1);
    if (level&2) KEY(KEY_RIGHTALT,1);
    KEY(code,1);
    n++; // SYN_REPORT
    KEY(code,0);
    if (level&2) KEY(KEY_RIGHTALT,0);
    if (level&1) KEY(KEY_LEFTSHIFT,0);
    n++;
#undef KEY
    ssize_t size = n*sizeof *events;
    return write(fd,events,size) == size;
}
