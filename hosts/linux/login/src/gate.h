#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <pwd.h>
#include <systemd/sd-bus.h>
#include <unistd.h>

#define LOGIN "org.freedesktop.login1"
#define SEAT "/org/freedesktop/login1/seat/seat0"
#define SESSION LOGIN ".Session"
static sd_bus *bus;
bool dynamic_greeter_uid(unsigned);
bool eligible(const char *,const char *,const char *,const char *,int,unsigned,unsigned,const char *,const char *);
bool next_picture(const unsigned char *,ssize_t,int);

static bool active(char path[256]) {
    sd_bus_message *reply = NULL;
    const char *id, *p;
    int r = sd_bus_get_property(bus,LOGIN,SEAT,LOGIN ".Seat","ActiveSession",NULL,&reply,"(so)");
    if (r >= 0) r = sd_bus_message_read(reply,"(so)",&id,&p);
    bool ok = r > 0 && *id && strlen(p) < 256;
    if (ok) strcpy(path,p);
    sd_bus_message_unref(reply);
    return ok;
}

static unsigned minimum(void) {
    unsigned uid = 1000;
    FILE *file = fopen("/etc/login.defs","re");
    if (file) {
        char line[512];
        while (fgets(line,sizeof line,file))
            if (sscanf(line," UID_MIN %u",&uid) == 1) break;
        fclose(file);
    }
    return uid;
}

// The caller supplies the keeper's path, or "" only when looking for a new session.
static bool greeter(const char *first, char path[256]) {
    if (!bus) {
        if (sd_bus_open_system(&bus) < 0) return false;
        if (sd_bus_set_method_call_timeout(bus,100000) < 0) return false;
    }
    char after[256], *kind = NULL, *type = NULL, *name = NULL;
    int remote = 1;
    sd_bus_message *reply = NULL;
    const char *user;
    uint32_t uid;
    bool ok = active(path) && (!*first || !strcmp(path,first)) &&
        sd_bus_get_property_string(bus,LOGIN,path,SESSION,"Class",NULL,&kind) >= 0 &&
        !strcmp(kind,"greeter") &&
        sd_bus_get_property_string(bus,LOGIN,path,SESSION,"Type",NULL,&type) >= 0 &&
        sd_bus_get_property_trivial(bus,LOGIN,path,SESSION,"Remote",NULL,'b',&remote) >= 0 &&
        sd_bus_get_property_string(bus,LOGIN,path,SESSION,"Name",NULL,&name) >= 0 &&
        sd_bus_get_property(bus,LOGIN,path,SESSION,"User",NULL,&reply,"(uo)") >= 0 &&
        sd_bus_message_read(reply,"(uo)",&uid,&user) > 0;
    if (ok) {
        unsigned min = minimum();
        struct passwd *pw = uid < min && !dynamic_greeter_uid(uid) ? getpwuid(uid) : NULL;
        ok = eligible(first,path,kind,type,remote,uid,min,name,pw ? pw->pw_shell : NULL) &&
             active(after) && !strcmp(path,after);
    }
    free(kind);
    free(type);
    free(name);
    sd_bus_message_unref(reply);
    return ok;
}
