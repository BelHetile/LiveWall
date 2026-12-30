// raw <pid of WindowServer>: what the app asks macOS about the displays, before Rust reads the answer.
#import <AppKit/AppKit.h>

typedef struct { uint8_t *bytes; size_t length; } LWDefaultBuffer;
int lw_multi_display_snapshot(int32_t pid, LWDefaultBuffer *out);

int main(int argc, const char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        LWDefaultBuffer out = {0};
        int result = lw_multi_display_snapshot(argc > 1 ? atoi(argv[1]) : 0, &out);
        printf("result %d: %.*s\n", result, (int)out.length, out.bytes ? (const char *)out.bytes : "");
    }
    return 0;
}
