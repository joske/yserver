/* Virtual relative mouse for the xi2-raw-motion A/B (xi2-raw-motion.sh).
 *
 *   uinput-mouse <name> <go-file> <done-file>
 *
 * Creates the device, waits (up to 120 s) for <go-file>, plays a fixed
 * script of REL_X/REL_Y frames with real gaps so acceleration engages on the
 * bursts, prints the expected count sums, touches <done-file>, and removes
 * the device 3 s later. Needs /dev/uinput (modprobe uinput) and root. */
#include <fcntl.h>
#include <linux/uinput.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <unistd.h>

static int fd;
static long sum_x, sum_y, frames;

static void emit(int type, int code, int value)
{
    struct input_event ev;
    memset(&ev, 0, sizeof ev);
    ev.type = type;
    ev.code = code;
    ev.value = value;
    if (write(fd, &ev, sizeof ev) != sizeof ev) {
        perror("uinput write");
        exit(1);
    }
}

static void phase(const char *label, int n, int dx, int dy, int gap_us)
{
    printf("phase %-14s n=%d dx=%d dy=%d gap_us=%d\n", label, n, dx, dy, gap_us);
    for (int i = 0; i < n; i++) {
        if (dx)
            emit(EV_REL, REL_X, dx);
        if (dy)
            emit(EV_REL, REL_Y, dy);
        emit(EV_SYN, SYN_REPORT, 0);
        sum_x += dx;
        sum_y += dy;
        frames++;
        usleep(gap_us);
    }
    /* A pause between phases lets the accel filter's velocity decay. */
    usleep(400000);
}

int main(int argc, char **argv)
{
    if (argc != 4) {
        fprintf(stderr, "usage: %s <name> <go-file> <done-file>\n", argv[0]);
        return 2;
    }
    fd = open("/dev/uinput", O_WRONLY | O_NONBLOCK);
    if (fd < 0) {
        perror("/dev/uinput");
        return 1;
    }
    ioctl(fd, UI_SET_EVBIT, EV_KEY);
    ioctl(fd, UI_SET_KEYBIT, BTN_LEFT);
    ioctl(fd, UI_SET_KEYBIT, BTN_RIGHT);
    ioctl(fd, UI_SET_KEYBIT, BTN_MIDDLE);
    ioctl(fd, UI_SET_EVBIT, EV_REL);
    ioctl(fd, UI_SET_RELBIT, REL_X);
    ioctl(fd, UI_SET_RELBIT, REL_Y);

    struct uinput_setup us;
    memset(&us, 0, sizeof us);
    us.id.bustype = BUS_USB;
    us.id.vendor = 0x1234;
    us.id.product = 0x5678;
    snprintf(us.name, UINPUT_MAX_NAME_SIZE, "%s", argv[1]);
    if (ioctl(fd, UI_DEV_SETUP, &us) < 0 || ioctl(fd, UI_DEV_CREATE) < 0) {
        perror("uinput create");
        return 1;
    }
    printf("created %s\n", argv[1]);
    fflush(stdout);

    struct stat st;
    int waited = 0;
    while (stat(argv[2], &st) != 0 && waited < 1200) {
        usleep(100000);
        waited++;
    }
    if (waited >= 1200) {
        fprintf(stderr, "uinput-mouse: %s never appeared\n", argv[2]);
        return 1;
    }

    phase("slow+x", 20, 1, 0, 60000);
    phase("slow+y", 20, 0, 1, 60000);
    phase("slow-xy", 20, -1, -1, 60000);
    phase("burst+", 40, 15, 7, 8000);
    phase("medium-", 20, -3, -2, 30000);
    phase("burst-", 30, -25, 10, 4000);
    phase("fast-diag", 30, 1, -1, 10000);
    printf("expected frames=%ld count_x=%ld count_y=%ld\n", frames, sum_x, sum_y);
    fflush(stdout);

    int done = open(argv[3], O_WRONLY | O_CREAT, 0644);
    if (done >= 0)
        close(done);
    sleep(3);
    ioctl(fd, UI_DEV_DESTROY);
    close(fd);
    return 0;
}
