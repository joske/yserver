/* XI2 RawMotion recorder for the xi2-raw-motion A/B (xi2-raw-motion.sh).
 *
 *   xi2-raw-motion-probe <ready-file> [idle-seconds] [max-seconds]
 *
 * Two connections select XI_RawMotion on the root: one for
 * XIAllMasterDevices ("master"), one for XIAllDevices ("all"). Touches
 * <ready-file> once both selections are in place, prints every event with
 * full precision, and exits after idle-seconds without events (default 3,
 * counted from the first event) or max-seconds (default 60). Ends with one
 * SUM line per (selection, deviceid, sourceid). */
#include <X11/Xlib.h>
#include <X11/extensions/XInput2.h>
#include <fcntl.h>
#include <math.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#define NAXES 4
#define MAXKEYS 32

struct key {
    const char *sel;
    int dev, src;
    long n, frac_raw, frac_val, raw_eq_val;
    double raw[NAXES], val[NAXES];
};

static struct key keys[MAXKEYS];
static int nkeys;

static struct key *lookup(const char *sel, int dev, int src)
{
    for (int i = 0; i < nkeys; i++)
        if (keys[i].sel == sel && keys[i].dev == dev && keys[i].src == src)
            return &keys[i];
    if (nkeys == MAXKEYS)
        return NULL;
    struct key *k = &keys[nkeys++];
    memset(k, 0, sizeof *k);
    k->sel = sel;
    k->dev = dev;
    k->src = src;
    return k;
}

static int is_frac(double v) { return fabs(v - nearbyint(v)) > 1e-9; }

static double now(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec + ts.tv_nsec / 1e9;
}

static int select_raw(Display *dpy, int deviceid, int *opcode)
{
    int ev, err, major = 2, minor = 2;
    if (!XQueryExtension(dpy, "XInputExtension", opcode, &ev, &err))
        return -1;
    if (XIQueryVersion(dpy, &major, &minor) != Success)
        return -1;
    unsigned char m[XIMaskLen(XI_LASTEVENT)] = {0};
    XISetMask(m, XI_RawMotion);
    XIEventMask mask = {.deviceid = deviceid, .mask_len = sizeof m, .mask = m};
    XISelectEvents(dpy, DefaultRootWindow(dpy), &mask, 1);
    XSync(dpy, False);
    return 0;
}

static void drain(Display *dpy, int opcode, const char *sel, double *last)
{
    while (XPending(dpy)) {
        XEvent e;
        XNextEvent(dpy, &e);
        XGenericEventCookie *c = &e.xcookie;
        if (c->type != GenericEvent || c->extension != opcode || !XGetEventData(dpy, c))
            continue;
        if (c->evtype == XI_RawMotion) {
            XIRawEvent *r = c->data;
            struct key *k = lookup(sel, r->deviceid, r->sourceid);
            double raw[NAXES] = {0}, val[NAXES] = {0};
            int idx = 0, eq = 1, fr = 0, fv = 0;
            printf("ev sel=%s dev=%d src=%d time=%lu", sel, r->deviceid, r->sourceid,
                   (unsigned long)r->time);
            for (int a = 0; a < r->valuators.mask_len * 8; a++) {
                if (!XIMaskIsSet(r->valuators.mask, a))
                    continue;
                double rv = r->raw_values[idx], vv = r->valuators.values[idx];
                idx++;
                printf(" a%d raw=%.17g val=%.17g", a, rv, vv);
                if (a < NAXES) {
                    raw[a] = rv;
                    val[a] = vv;
                }
                if (rv != vv)
                    eq = 0;
                fr |= is_frac(rv);
                fv |= is_frac(vv);
            }
            printf("\n");
            if (k) {
                k->n++;
                for (int a = 0; a < NAXES; a++) {
                    k->raw[a] += raw[a];
                    k->val[a] += val[a];
                }
                k->frac_raw += fr;
                k->frac_val += fv;
                k->raw_eq_val += eq;
            }
            *last = now();
        }
        XFreeEventData(dpy, c);
    }
}

int main(int argc, char **argv)
{
    if (argc < 2) {
        fprintf(stderr, "usage: %s <ready-file> [idle-s] [max-s]\n", argv[0]);
        return 2;
    }
    double idle = argc > 2 ? atof(argv[2]) : 3, max = argc > 3 ? atof(argv[3]) : 60;
    Display *dm = XOpenDisplay(NULL), *da = XOpenDisplay(NULL);
    if (!dm || !da) {
        fprintf(stderr, "cannot open display\n");
        return 1;
    }
    int om, oa;
    if (select_raw(dm, XIAllMasterDevices, &om) || select_raw(da, XIAllDevices, &oa)) {
        fprintf(stderr, "no XI 2.2\n");
        return 1;
    }
    int fd = open(argv[1], O_WRONLY | O_CREAT, 0644);
    if (fd >= 0)
        close(fd);
    double start = now(), last = 0;
    struct pollfd p[2] = {{ConnectionNumber(dm), POLLIN, 0}, {ConnectionNumber(da), POLLIN, 0}};
    for (;;) {
        drain(dm, om, "master", &last);
        drain(da, oa, "all", &last);
        double t = now();
        if (t - start > max || (last > 0 && t - last > idle))
            break;
        poll(p, 2, 100);
    }
    for (int i = 0; i < nkeys; i++) {
        struct key *k = &keys[i];
        printf("SUM sel=%s dev=%d src=%d n=%ld raw_x=%.17g raw_y=%.17g val_x=%.17g val_y=%.17g"
               " frac_raw=%ld frac_val=%ld raw_eq_val=%ld\n",
               k->sel, k->dev, k->src, k->n, k->raw[0], k->raw[1], k->val[0], k->val[1],
               k->frac_raw, k->frac_val, k->raw_eq_val);
    }
    if (nkeys == 0)
        printf("SUM none\n");
    return 0;
}
