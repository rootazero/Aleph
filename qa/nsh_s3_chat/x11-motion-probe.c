#define _POSIX_C_SOURCE 200809L
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static long long monotonic_ns(void) {
    struct timespec value;
    clock_gettime(CLOCK_MONOTONIC, &value);
    return value.tv_sec * 1000000000LL + value.tv_nsec;
}

int main(int argc, char **argv) {
    if (argc != 7) return 2;
    Display *display = XOpenDisplay(NULL);
    if (display == NULL) return 3;
    Window window = strtoul(argv[1], NULL, 10);
    int left = atoi(argv[2]);
    int top = atoi(argv[3]);
    int width = atoi(argv[4]);
    int height = atoi(argv[5]);
    FILE *output = fopen(argv[6], "w");
    if (output == NULL) return 4;
    XWindowAttributes bounds;
    if (!XGetWindowAttributes(display, window, &bounds) || left < 0 || top < 0 ||
        width < 1 || height < 1 || left + width > bounds.width || top + height > bounds.height) {
        return 5;
    }
    const long long start = monotonic_ns();
    for (int frame = 0; frame < 168; ++frame) {
        const long long due = start + frame * 1000000000LL / 60;
        const struct timespec next = {due / 1000000000LL, due % 1000000000LL};
        clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &next, NULL);
        const long long elapsed = monotonic_ns() - start;
        XImage *image = XGetImage(display, window, left, top, width, height, AllPlanes, ZPixmap);
        if (image == NULL) return 6;
        fprintf(output, "%.3f", elapsed / 1000000.0);
        for (int y = 0; y < height; ++y) {
            int dark = 0;
            for (int x = 0; x < width; ++x) {
                const unsigned long pixel = XGetPixel(image, x, y);
                if (((pixel >> 16) & 255) < 155 && ((pixel >> 8) & 255) < 155 && (pixel & 255) < 155) {
                    ++dark;
                }
            }
            fprintf(output, " %d", dark);
        }
        fputc('\n', output);
        XDestroyImage(image);
    }
    fclose(output);
    XCloseDisplay(display);
    return 0;
}
