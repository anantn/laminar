#include <stdbool.h>
#include <string.h>
#include <sys/types.h>

bool dynamic_greeter_uid(unsigned uid) {
    return uid >= 60578 && uid <= 60705;
}

static bool gdm_greeter(const char *name) {
    const char prefix[] = "gdm-greeter-";
    if (!strcmp(name,"gdm-greeter")) return true;
    if (strncmp(name,prefix,sizeof prefix - 1)) return false;
    const char *suffix = name + sizeof prefix - 1;
    return *suffix && suffix[strspn(suffix,"0123456789")] == '\0';
}

bool eligible(const char *first, const char *active, const char *kind, const char *type,
              int remote, unsigned uid, unsigned minimum, const char *name, const char *shell) {
    if (!*active || (*first && strcmp(first,active)) || remote || strcmp(kind,"greeter") ||
        (strcmp(type,"wayland") && strcmp(type,"x11")) || !uid) return false;
    if (dynamic_greeter_uid(uid)) return gdm_greeter(name);
    if (uid >= minimum) return false;
    return !strcmp(name,"gdm") || gdm_greeter(name) ||
           !strcmp(name,"lightdm") || !strcmp(name,"sddm") || !strcmp(name,"greeter") ||
           (shell && (!strcmp(shell,"/usr/sbin/nologin") || !strcmp(shell,"/sbin/nologin") ||
                      !strcmp(shell,"/bin/false") || !strcmp(shell,"/usr/bin/false")));
}

bool next_picture(const unsigned char *packet, ssize_t n, int flags) {
    return n == 1 && !flags && packet[0] == 1;
}
