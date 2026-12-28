// Disposable, read-only native default-Space probe. Not part of LiveWall's
// shipped target. No app startup, wallpaper assignment, keychain, library,
// socket, file contents or network access. Only the wrapper sees ephemeral
// keyed digests; its public output is categorical. A matching readback does
// not establish the scope of any hypothetical future wallpaper setter.
#import <AppKit/AppKit.h>
#import <ColorSync/ColorSync.h>
#import <CommonCrypto/CommonHMAC.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <Security/AuthSession.h>
#include <dlfcn.h>
#include <errno.h>
#include <libproc.h>
#include <limits.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/proc.h>
#include <sys/stat.h>
#include <sys/sysctl.h>
#include <unistd.h>

static const NSUInteger kMaxReadbackBytes = 1024 * 1024;
static const unsigned kSamples = 3;

typedef uint32_t (*MainConnectionFn)(void);
typedef CFArrayRef (*CopySpacesFn)(uint32_t);
typedef CFDictionaryRef (*CopyPictureFn)(uint32_t, int32_t, CFStringRef);

typedef struct {
    MainConnectionFn connection;
    CopySpacesFn spaces;
    CopyPictureFn picture;
} ReadApis;

static BOOL loadReadApis(ReadApis *apis) {
    // Match the native read signatures in platform/spaces.rs and
    // platform/desktop.rs. Deliberately do not load mutation symbols.
    void *graphics = dlopen("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics",
                            RTLD_LAZY | RTLD_LOCAL);
    void *services = dlopen("/System/Library/Frameworks/ApplicationServices.framework/"
                           "Frameworks/HIServices.framework/HIServices", RTLD_LAZY | RTLD_LOCAL);
    if (!graphics || !services) return NO;
    apis->connection = (MainConnectionFn)dlsym(graphics, "CGSMainConnectionID");
    apis->spaces = (CopySpacesFn)dlsym(graphics, "CGSCopyManagedDisplaySpaces");
    apis->picture = (CopyPictureFn)dlsym(services, "DesktopPictureCopyDisplayForSpace");
    return apis->connection && apis->spaces && apis->picture;
}

static BOOL integer(id value, int64_t *out) {
    if (![value isKindOfClass:[NSNumber class]] || CFGetTypeID((__bridge CFTypeRef)value) != CFNumberGetTypeID()) return NO;
    CFNumberRef number = (__bridge CFNumberRef)value;
    return !CFNumberIsFloatType(number) && CFNumberGetValue(number, kCFNumberSInt64Type, out);
}

static BOOL boolean(id value, BOOL *out) {
    if (![value isKindOfClass:[NSNumber class]]) return NO;
    if (CFGetTypeID((__bridge CFTypeRef)value) == CFBooleanGetTypeID()) {
        *out = CFBooleanGetValue((__bridge CFBooleanRef)value);
        return YES;
    }
    int64_t n = 0;
    if (!integer(value, &n) || (n != 0 && n != 1)) return NO;
    *out = n != 0;
    return YES;
}

static NSString *uuidString(id value) {
    if (![value isKindOfClass:[NSString class]]) return nil;
    return [[NSUUID alloc] initWithUUIDString:(NSString *)value].UUIDString;
}

// This pure parser is used for the real CGS read and for all native fixtures.
// Require exact one-display/one-User-Space topology. In the native dictionary
// the raw UUID and numeric id64 are different values; never substitute one
// for the other. The Current Space numeric ID must independently match.
static BOOL parseTopology(id object, NSString *physicalUUID, int64_t *spaceID) {
    if (![object isKindOfClass:[NSArray class]] || !physicalUUID || !spaceID) return NO;
    NSArray *displays = object;
    if (displays.count != 1 || ![displays[0] isKindOfClass:[NSDictionary class]]) return NO;
    NSDictionary *display = displays[0];
    if (![uuidString(display[@"Display Identifier"]) isEqualToString:physicalUUID]) return NO;
    id listed = display[@"Spaces"];
    id currentObject = display[@"Current Space"];
    if (![listed isKindOfClass:[NSArray class]] || ![currentObject isKindOfClass:[NSDictionary class]]) return NO;
    NSArray *spaces = listed;
    if (spaces.count != 1 || ![spaces[0] isKindOfClass:[NSDictionary class]]) return NO;
    NSDictionary *row = spaces[0];
    NSDictionary *current = currentObject;
    if (![row[@"uuid"] isKindOfClass:[NSString class]] || ![row[@"uuid"] isEqualToString:@""]
        || ![current[@"uuid"] isKindOfClass:[NSString class]] || ![current[@"uuid"] isEqualToString:@""]) return NO;
    int64_t kind = -1, listedID = 0, currentID = 0;
    if (!integer(row[@"type"], &kind) || kind != 0
        || !integer(row[@"id64"], &listedID) || listedID <= 0
        || !integer(current[@"id64"], &currentID) || currentID != listedID) return NO;
    // Some releases omit type in Current Space; the unique matching listed
    // row establishes its type. If present, it may not contradict that row.
    if (current[@"type"] && (!integer(current[@"type"], &kind) || kind != 0)) return NO;
    *spaceID = listedID;
    return YES;
}

static NSString *bootEpoch(void) {
    char value[128] = {0};
    size_t size = sizeof(value);
    if (sysctlbyname("kern.bootsessionuuid", value, &size, NULL, 0) != 0
        || size == 0 || size > sizeof(value) || !memchr(value, '\0', size)) return nil;
    return uuidString([NSString stringWithUTF8String:value]);
}

// The optional hardware-set number is not the graphical Security session ID.
// Modern macOS may omit it. Represent absence with a distinct typed plist
// tag, never a made-up numeric value. Present values retain the documented
// UInt32 type/range guard and cannot be substituted for physical UUID proof.
static NSArray *consoleSetIdentity(id value) {
    if (!value) return @[@"absent"];
    int64_t number = -1;
    if (!integer(value, &number) || number < 0 || number > UINT32_MAX) return nil;
    return @[@"present", @(number)];
}

static NSDictionary *guiEpoch(void) {
    if (getuid() == 0 || getuid() != geteuid()) return nil;
    struct stat console = {0};
    if (stat("/dev/console", &console) != 0 || console.st_uid != getuid()) return nil;
    CFDictionaryRef raw = CGSessionCopyCurrentDictionary();
    if (!raw) return nil;
    if (CFGetTypeID(raw) != CFDictionaryGetTypeID()) {
        CFRelease(raw);
        return nil;
    }
    NSDictionary *session = CFBridgingRelease(raw);
    BOOL onConsole = NO, login = NO, locked = NO;
    int64_t user = -1;
    if (!boolean(session[(__bridge NSString *)kCGSessionOnConsoleKey], &onConsole) || !onConsole
        || !boolean(session[(__bridge NSString *)kCGSessionLoginDoneKey], &login) || !login
        || !integer(session[(__bridge NSString *)kCGSessionUserIDKey], &user)
        || user != (int64_t)getuid()) return nil;
    NSArray *consoleSet = consoleSetIdentity(session[(__bridge NSString *)kCGSessionConsoleSetKey]);
    if (!consoleSet) return nil;
    // This optional native flag is not an unlock mechanism. A present
    // operator is independently required by the wrapper; any explicit
    // locked/unrecognized flag blocks the probe.
    id lockFlag = session[@"CGSSessionScreenIsLocked"];
    if (lockFlag && (!boolean(lockFlag, &locked) || locked)) return nil;
    SecuritySessionId loginID = noSecuritySession;
    SessionAttributeBits flags = 0;
    if (SessionGetInfo(callerSecuritySession, &loginID, &flags) != errSecSuccess
        || loginID == noSecuritySession || loginID == callerSecuritySession
        || !(flags & sessionHasGraphicAccess) || (flags & (sessionIsRoot | sessionIsRemote))) return nil;
    return @{@"login": @(loginID), @"user": @(user), @"console": consoleSet};
}

// SDK-public, targeted read-only KERN_PROC_PID metadata. Do not query all
// processes or substitute a guessed PID/start time when the OS denies it.
static NSDictionary *windowServerIdentity(pid_t pid, const struct kinfo_proc *info, size_t size) {
    if (pid <= 0 || !info || size != sizeof(*info) || info->kp_proc.p_pid != pid
        || !memchr(info->kp_proc.p_comm, '\0', sizeof(info->kp_proc.p_comm))
        || strcmp(info->kp_proc.p_comm, "WindowServer") != 0
        || info->kp_proc.p_starttime.tv_sec <= 0 || info->kp_proc.p_starttime.tv_usec < 0
        || info->kp_proc.p_starttime.tv_usec >= 1000000) return nil;
    return @{@"pid": @(pid), @"start_seconds": @(info->kp_proc.p_starttime.tv_sec),
             @"start_microseconds": @(info->kp_proc.p_starttime.tv_usec)};
}

static NSDictionary *windowServerProcess(pid_t pid) {
    if (pid <= 0) return nil;
    int query[] = {CTL_KERN, KERN_PROC, KERN_PROC_PID, pid};
    struct kinfo_proc info = {0};
    size_t size = sizeof(info);
    if (sysctl(query, 4, &info, &size, NULL, 0) != 0) return nil;
    return windowServerIdentity(pid, &info, size);
}

static NSDictionary *windowServerEpoch(pid_t pid) {
    NSDictionary *before = windowServerProcess(pid);
    if (!before) return nil;
    char path[PROC_PIDPATHINFO_MAXSIZE] = {0};
    if (proc_pidpath(pid, path, (uint32_t)sizeof(path)) <= 0
        || !memchr(path, '\0', sizeof(path))) return nil;
    NSString *executable = [NSString stringWithUTF8String:path];
    // Independent system executable proof. Bracket this with exact process
    // epochs so a recycled PID cannot join a previous name to a new path.
    if (![executable hasPrefix:@"/System/Library/"]
        || ![executable.lastPathComponent isEqualToString:@"WindowServer"]) return nil;
    NSDictionary *after = windowServerProcess(pid);
    return [before isEqual:after] ? before : nil;
}

static NSDictionary *authority(ReadApis apis, pid_t pid, NSScreen **screenOut, NSString **reason) {
    NSDictionary *gui = guiEpoch();
    if (!gui) { *reason = @"gui-session-unverified"; return nil; }
    NSString *boot = bootEpoch();
    if (!boot) { *reason = @"boot-epoch-unverified"; return nil; }
    NSDictionary *server = windowServerEpoch(pid);
    if (!server) { *reason = @"windowserver-epoch-unverified"; return nil; }

    CGDirectDisplayID online[2] = {0}, active[2] = {0};
    uint32_t onlineCount = 0, activeCount = 0;
    NSArray<NSScreen *> *screens = NSScreen.screens;
    CGDirectDisplayID main = CGMainDisplayID();
    int64_t screenID = 0;
    if (!main || screens.count != 1
        || CGGetOnlineDisplayList(2, online, &onlineCount) != kCGErrorSuccess || onlineCount != 1
        || CGGetActiveDisplayList(2, active, &activeCount) != kCGErrorSuccess || activeCount != 1
        || online[0] != main || active[0] != main || CGDisplayIsAsleep(main)
        || CGDisplayIsInMirrorSet(main) || CGDisplayMirrorsDisplay(main) != kCGNullDirectDisplay
        || !integer(screens[0].deviceDescription[@"NSScreenNumber"], &screenID)
        || screenID != (int64_t)main) { *reason = @"display-unverified"; return nil; }
    CFUUIDRef rawUUID = CGDisplayCreateUUIDFromDisplayID(main);
    if (!rawUUID) { *reason = @"display-unverified"; return nil; }
    CFStringRef rawText = CFUUIDCreateString(NULL, rawUUID);
    CFRelease(rawUUID);
    NSString *physical = rawText ? uuidString(CFBridgingRelease(rawText)) : nil;
    if (!physical) { *reason = @"display-unverified"; return nil; }

    uint32_t connection = apis.connection();
    CFArrayRef rawTopology = connection ? apis.spaces(connection) : NULL;
    if (!rawTopology) { *reason = @"topology-unverified"; return nil; }
    if (CFGetTypeID(rawTopology) != CFArrayGetTypeID()) {
        CFRelease(rawTopology);
        *reason = @"topology-unverified";
        return nil;
    }
    NSArray *topology = CFBridgingRelease(rawTopology);
    int64_t spaceID = 0;
    if (!parseTopology(topology, physical, &spaceID)) { *reason = @"topology-unverified"; return nil; }

    *screenOut = screens[0];
    return @{@"boot": boot, @"gui": gui, @"windowserver": server,
             @"physical_display": physical, @"display_number": @(main), @"space_number": @(spaceID)};
}

// No file contents are opened or hashed. Verify only the canonical path and
// regular-file identity so two readers cannot "match" by URL spelling alone.
static NSDictionary *pathIdentity(id value) {
    if (![value isKindOfClass:[NSString class]]) return nil;
    NSString *path = value;
    if (!path.isAbsolutePath) return nil;
    const char *input = path.fileSystemRepresentation;
    char resolved[PATH_MAX] = {0};
    struct stat note = {0};
    if (!input || !realpath(input, resolved) || stat(resolved, &note) != 0 || !S_ISREG(note.st_mode)) return nil;
    NSString *canonical = [NSString stringWithUTF8String:resolved];
    if (!canonical) return nil;
    return @{@"path": canonical, @"device": @(note.st_dev), @"inode": @(note.st_ino),
             @"length": @(note.st_size), @"modified_seconds": @(note.st_mtimespec.tv_sec),
             @"modified_nanos": @(note.st_mtimespec.tv_nsec)};
}

static NSData *plistRoundtrip(id value) {
    if (!value || ![NSPropertyListSerialization propertyList:value isValidForFormat:NSPropertyListBinaryFormat_v1_0]) return nil;
    NSData *encoded = [NSPropertyListSerialization dataWithPropertyList:value
                                                                 format:NSPropertyListBinaryFormat_v1_0 options:0 error:NULL];
    if (!encoded || encoded.length == 0 || encoded.length > kMaxReadbackBytes) return nil;
    id decoded = [NSPropertyListSerialization propertyListWithData:encoded options:NSPropertyListImmutable
                                                            format:NULL error:NULL];
    return [value isEqual:decoded] ? encoded : nil;
}

// The public options dictionary may contain an NSColor (not a property-list
// value). Restrict it to documented keys/types, verify secure in-memory
// roundtrip for a simple RGB-convertible color, and require equality. Unknown
// options are opaque original configuration, not safe rollback evidence.
static NSDictionary *publicOptions(id object) {
    if (![object isKindOfClass:[NSDictionary class]]) return nil;
    NSDictionary *options = object;
    NSMutableDictionary *normalized = [NSMutableDictionary dictionary];
    for (id key in options) {
        if (![key isKindOfClass:[NSString class]]) return nil;
        id value = options[key];
        if ([key isEqual:NSWorkspaceDesktopImageScalingKey]) {
            int64_t scaling = 0;
            if (!integer(value, &scaling) || scaling < 0 || scaling > 3) return nil;
            normalized[key] = @(scaling);
        } else if ([key isEqual:NSWorkspaceDesktopImageAllowClippingKey]) {
            BOOL clipping = NO;
            if (!boolean(value, &clipping)) return nil;
            normalized[key] = @(clipping);
        } else if ([key isEqual:NSWorkspaceDesktopImageFillColorKey]) {
            if (![value isKindOfClass:[NSColor class]]) return nil;
            NSColor *color = value;
            if (color.type != NSColorTypeComponentBased) return nil;
            NSColor *rgb = [color colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
            if (!rgb || !isfinite(rgb.redComponent) || !isfinite(rgb.greenComponent)
                || !isfinite(rgb.blueComponent) || !isfinite(rgb.alphaComponent)) return nil;
            NSData *archive = [NSKeyedArchiver archivedDataWithRootObject:color requiringSecureCoding:YES error:NULL];
            if (!archive || archive.length == 0 || archive.length > kMaxReadbackBytes) return nil;
            NSColor *decoded = [NSKeyedUnarchiver unarchivedObjectOfClass:[NSColor class] fromData:archive error:NULL];
            if (![color isEqual:decoded]) return nil;
            // Do not fingerprint object-archive ordering: use the original
            // component values and exact color-space profile instead. The
            // archive roundtrip above is an independent restorability check.
            NSData *profile = color.colorSpace.ICCProfileData;
            NSInteger count = color.numberOfComponents;
            if (!profile || profile.length == 0 || profile.length > kMaxReadbackBytes || count < 1 || count > 16) return nil;
            CGFloat components[16] = {0};
            [color getComponents:components];
            NSMutableArray *values = [NSMutableArray arrayWithCapacity:(NSUInteger)count];
            for (NSInteger i = 0; i < count; ++i) {
                if (!isfinite(components[i])) return nil;
                [values addObject:@(components[i])];
            }
            normalized[key] = @{@"color_profile": profile, @"components": values,
                                @"color_model": @(color.colorSpace.colorSpaceModel)};
        } else {
            return nil;
        }
    }
    return plistRoundtrip(normalized) ? [normalized copy] : nil;
}

static NSDictionary *readbacks(ReadApis apis, NSDictionary *identity, NSScreen *screen, NSString **reason) {
    uint32_t display = [identity[@"display_number"] unsignedIntValue];
    // The raw token really is empty. Do not invent a string identifier from
    // id64 or substitute a different display/current-space selector.
    CFDictionaryRef rawConfig = apis.picture(display, 0, CFSTR(""));
    if (!rawConfig) { *reason = @"native-readback-unavailable"; return nil; }
    if (CFGetTypeID(rawConfig) != CFDictionaryGetTypeID()) {
        CFRelease(rawConfig);
        *reason = @"native-readback-unavailable";
        return nil;
    }
    NSDictionary *config = CFBridgingRelease(rawConfig);
    if (config.count == 0) { *reason = @"native-readback-unavailable"; return nil; }

    NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
    NSURL *url = [workspace desktopImageURLForScreen:screen];
    NSDictionary *options = [workspace desktopImageOptionsForScreen:screen];
    if (!url || !url.isFileURL || !options) { *reason = @"screen-readback-unavailable"; return nil; }

    NSDictionary *nativePath = pathIdentity(config[@"ImageFilePath"]);
    NSDictionary *publicPath = pathIdentity(url.path);
    if (!nativePath || !publicPath) { *reason = @"wallpaper-path-unverified"; return nil; }
    if (![nativePath isEqual:publicPath]) { *reason = @"dual-readback-mismatch"; return nil; }
    if (!plistRoundtrip(config)) { *reason = @"native-config-not-roundtrippable"; return nil; }
    NSDictionary *safeOptions = publicOptions(options);
    if (!safeOptions) { *reason = @"public-options-not-roundtrippable"; return nil; }
    // Values are used only in this process and in ephemeral keyed digests.
    return @{@"native": config, @"public": safeOptions, @"path": nativePath};
}

// Deterministic typed encoding for the keyed comparison across independent
// process hash seeds. Preserve numeric types and exact data/date/string
// values, sort only dictionary keys, bound nesting and object count. The
// native property-list roundtrip remains a separate requirement.
static NSString *doubleBits(double value) {
    if (!isfinite(value)) return nil;
    uint64_t bits = 0;
    memcpy(&bits, &value, sizeof(bits));
    return [NSString stringWithFormat:@"%016llx", (unsigned long long)bits];
}

static id canonicalValue(id value, NSUInteger depth, NSUInteger *nodes) {
    if (!value || depth > 32 || ++(*nodes) > 8192) return nil;
    if ([value isKindOfClass:[NSString class]]) return @[@"string", value];
    if ([value isKindOfClass:[NSNumber class]]) {
        CFTypeID type = CFGetTypeID((__bridge CFTypeRef)value);
        if (type == CFBooleanGetTypeID()) return @[@"bool", @([value boolValue])];
        if (type != CFNumberGetTypeID()) return nil;
        if (CFNumberIsFloatType((__bridge CFNumberRef)value)) {
            NSString *bits = doubleBits([value doubleValue]);
            return bits ? @[@"real", bits] : nil;
        }
        return @[@"integer", [value stringValue]];
    }
    if ([value isKindOfClass:[NSData class]]) return @[@"data", [value base64EncodedStringWithOptions:0]];
    if ([value isKindOfClass:[NSDate class]]) {
        NSString *bits = doubleBits([value timeIntervalSinceReferenceDate]);
        return bits ? @[@"date", bits] : nil;
    }
    if ([value isKindOfClass:[NSArray class]]) {
        NSMutableArray *items = [NSMutableArray array];
        for (id item in (NSArray *)value) {
            id child = canonicalValue(item, depth + 1, nodes);
            if (!child) return nil;
            [items addObject:child];
        }
        return @[@"array", items];
    }
    if ([value isKindOfClass:[NSDictionary class]]) {
        NSDictionary *rows = value;
        for (id key in rows) if (![key isKindOfClass:[NSString class]]) return nil;
        NSArray *keys = [rows.allKeys sortedArrayUsingComparator:^NSComparisonResult(id a, id b) {
            return [(NSString *)a compare:(NSString *)b options:NSLiteralSearch];
        }];
        NSMutableArray *items = [NSMutableArray array];
        for (NSString *key in keys) {
            id child = canonicalValue(rows[key], depth + 1, nodes);
            if (!child) return nil;
            [items addObject:@[key, child]];
        }
        return @[@"dictionary", items];
    }
    return nil;
}

static NSString *digest(id value, const uint8_t key[32], const char *domain) {
    if (!plistRoundtrip(value)) return nil;
    NSUInteger nodes = 0;
    id canonical = canonicalValue(value, 0, &nodes);
    if (!canonical) return nil;
    NSData *encoded = [NSJSONSerialization dataWithJSONObject:canonical options:NSJSONWritingSortedKeys error:NULL];
    if (!encoded || encoded.length == 0 || encoded.length > 4 * kMaxReadbackBytes) return nil;
    NSMutableData *message = [NSMutableData dataWithBytes:domain length:strlen(domain) + 1];
    [message appendData:encoded];
    uint8_t hash[CC_SHA256_DIGEST_LENGTH] = {0};
    CCHmac(kCCHmacAlgSHA256, key, 32, message.bytes, message.length, hash);
    static const char digits[] = "0123456789abcdef";
    char text[CC_SHA256_DIGEST_LENGTH * 2 + 1] = {0};
    for (size_t i = 0; i < sizeof(hash); ++i) {
        text[i * 2] = digits[hash[i] >> 4];
        text[i * 2 + 1] = digits[hash[i] & 15];
    }
    return [NSString stringWithUTF8String:text];
}

static int emit(NSDictionary *value, int code) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:value options:0 error:NULL];
    if (!data || data.length > 2048) return 1;
    if (fwrite(data.bytes, 1, data.length, stdout) != data.length || fputc('\n', stdout) == EOF) return 1;
    return code;
}

static int blocked(NSString *reason) {
    return emit(@{@"status": @"blocked", @"setter_semantics": @"untested", @"reason": reason}, 2);
}

static int probe(pid_t pid, const uint8_t key[32]) {
    ReadApis apis = {0};
    if (!loadReadApis(&apis)) return blocked(@"read-api-unavailable");
    NSDictionary *firstIdentity = nil, *firstReadback = nil;
    for (unsigned sample = 0; sample < kSamples; ++sample) {
        NSString *reason = nil;
        NSScreen *screen = nil;
        NSDictionary *before = authority(apis, pid, &screen, &reason);
        if (!before) return blocked(reason ?: @"native-probe-failed");
        NSDictionary *observed = readbacks(apis, before, screen, &reason);
        if (!observed) return blocked(reason ?: @"native-probe-failed");
        NSScreen *afterScreen = nil;
        NSDictionary *after = authority(apis, pid, &afterScreen, &reason);
        if (!after) return blocked(reason ?: @"native-probe-failed");
        if (![before isEqual:after] || (firstIdentity && ![firstIdentity isEqual:before])) return blocked(@"identity-changed");
        if (firstReadback && ![firstReadback isEqual:observed]) return blocked(@"readback-changed");
        firstIdentity = before;
        firstReadback = observed;
        if (sample + 1 < kSamples) usleep(125000);
    }
    NSString *authorityDigest = digest(firstIdentity, key, "LiveWall-default-space-authority-v1");
    NSString *readbackDigest = digest(firstReadback, key, "LiveWall-default-space-readback-v1");
    if (!authorityDigest || !readbackDigest) return blocked(@"native-probe-failed");
    return emit(@{@"status": @"candidate", @"setter_semantics": @"untested",
                  @"samples": @(kSamples), @"authority_digest": authorityDigest,
                  @"readback_digest": readbackDigest}, 0);
}

static NSDictionary *fixtureDisplay(NSString *physical, NSArray *spaces, NSDictionary *current) {
    return @{@"Display Identifier": physical, @"Spaces": spaces, @"Current Space": current};
}

// Pure synthetic dictionary and option fixtures. Do not call any native
// session, display, process, wallpaper, filesystem or symbol readers here.
static int fixtureTests(void) {
    NSArray *absentConsole = consoleSetIdentity(nil);
    NSArray *zeroConsole = consoleSetIdentity(@0);
    NSArray *maxConsole = consoleSetIdentity(@(UINT32_MAX));
    if (![absentConsole isEqual:@[@"absent"]] || ![zeroConsole isEqual:@[@"present", @0]]
        || ![maxConsole isEqual:@[@"present", @(UINT32_MAX)]]
        || consoleSetIdentity(@(-1)) || consoleSetIdentity(@((uint64_t)UINT32_MAX + 1))
        || consoleSetIdentity(@YES) || consoleSetIdentity(@0.0) || consoleSetIdentity(@"0")
        || consoleSetIdentity([NSNull null])) return 1;
    struct kinfo_proc server = {0};
    server.kp_proc.p_pid = 42;
    memcpy(server.kp_proc.p_comm, "WindowServer", sizeof("WindowServer"));
    server.kp_proc.p_starttime.tv_sec = 123;
    server.kp_proc.p_starttime.tv_usec = 456;
    NSDictionary *serverEpoch = windowServerIdentity(42, &server, sizeof(server));
    if (![serverEpoch isEqual:@{@"pid": @42, @"start_seconds": @123, @"start_microseconds": @456}]
        || ![serverEpoch isEqual:windowServerIdentity(42, &server, sizeof(server))]
        || windowServerIdentity(0, &server, sizeof(server)) || windowServerIdentity(1, &server, sizeof(server))
        || windowServerIdentity(42, NULL, sizeof(server)) || windowServerIdentity(42, &server, 0)
        || windowServerIdentity(42, &server, sizeof(server)-1)
        || windowServerIdentity(42, &server, sizeof(server)+1)) return 1;
    struct kinfo_proc changedServer = server;
    changedServer.kp_proc.p_starttime.tv_usec++;
    if ([serverEpoch isEqual:windowServerIdentity(42, &changedServer, sizeof(changedServer))]) return 1;
    changedServer.kp_proc.p_starttime.tv_usec = 1000000;
    if (windowServerIdentity(42, &changedServer, sizeof(changedServer))) return 1;
    changedServer.kp_proc.p_starttime.tv_usec = -1;
    if (windowServerIdentity(42, &changedServer, sizeof(changedServer))) return 1;
    changedServer = server;
    changedServer.kp_proc.p_starttime.tv_sec = 0;
    if (windowServerIdentity(42, &changedServer, sizeof(changedServer))) return 1;
    changedServer.kp_proc.p_starttime.tv_sec = -1;
    if (windowServerIdentity(42, &changedServer, sizeof(changedServer))) return 1;
    changedServer = server;
    changedServer.kp_proc.p_comm[0] = 'X';
    if (windowServerIdentity(42, &changedServer, sizeof(changedServer))) return 1;
    memset(changedServer.kp_proc.p_comm, 'x', sizeof(changedServer.kp_proc.p_comm));
    if (windowServerIdentity(42, &changedServer, sizeof(changedServer))) return 1;
    NSString *physical = @"12345678-9ABC-4DEF-8123-456789ABCDEF";
    NSDictionary *row = @{@"uuid": @"", @"id64": @42, @"type": @0};
    NSDictionary *current = @{@"uuid": @"", @"id64": @42};
    NSDictionary *display = fixtureDisplay(physical, @[row], current);
    int64_t parsed = 0;
    if (!parseTopology(@[display], physical, &parsed) || parsed != 42) return 1;
    NSArray *invalidRows = @[
        @{@"uuid": @"", @"id64": @0, @"type": @0},
        @{@"uuid": @"", @"id64": @(-1), @"type": @0},
        @{@"uuid": @"", @"id64": @42.5, @"type": @0},
        @{@"uuid": @"", @"id64": @YES, @"type": @0},
        @{@"uuid": @"", @"id64": @42, @"type": @4},
        @{@"uuid": @"", @"id64": @42, @"type": @2},
        @{@"uuid": @"", @"id64": @42},
        @{@"uuid": @"*", @"id64": @42, @"type": @0},
        @{@"uuid": @"nonempty", @"id64": @42, @"type": @0},
        @{@"id64": @42, @"type": @0},
    ];
    for (NSDictionary *bad in invalidRows) {
        if (parseTopology(@[fixtureDisplay(physical, @[bad], current)], physical, &parsed)) return 1;
    }
    NSArray *invalidCurrent = @[
        @{@"uuid": @"", @"id64": @43},
        @{@"uuid": @"", @"id64": @0},
        @{@"uuid": @"", @"id64": @42, @"type": @4},
        @{@"uuid": @""},
        @{@"uuid": @"*", @"id64": @42},
        @{@"id64": @42},
    ];
    for (NSDictionary *bad in invalidCurrent) {
        if (parseTopology(@[fixtureDisplay(physical, @[row], bad)], physical, &parsed)) return 1;
    }
    if (parseTopology(@[fixtureDisplay(physical, @[], current)], physical, &parsed)
        || parseTopology(@[fixtureDisplay(physical, @[row, row], current)], physical, &parsed)
        || parseTopology(@[display, display], physical, &parsed)
        || parseTopology(@[display], @"00000000-0000-4000-8000-000000000000", &parsed)
        || parseTopology(@{}, physical, &parsed)
        || parseTopology(@[], physical, &parsed)) return 1;

    NSDictionary *native = @{@"ImageFilePath": @"/synthetic-not-opened/a.png", @"Placement": @"FillScreen"};
    if (!plistRoundtrip(native) || plistRoundtrip(@{@"opaque": [NSObject new]})) return 1;
    NSDictionary *opts = @{NSWorkspaceDesktopImageScalingKey: @0, NSWorkspaceDesktopImageAllowClippingKey: @YES};
    if (!publicOptions(opts)
        || publicOptions(@{@"unknown": @1})
        || publicOptions(@{NSWorkspaceDesktopImageScalingKey: @4})
        || publicOptions(@{NSWorkspaceDesktopImageAllowClippingKey: @2})
        || publicOptions(@{NSWorkspaceDesktopImageFillColorKey: @"not a color"})
        || !publicOptions(@{NSWorkspaceDesktopImageFillColorKey: [NSColor colorWithSRGBRed:0.1 green:0.2 blue:0.3 alpha:1.0]})) return 1;
    uint8_t key[32] = {1};
    NSString *absentDigest = digest(absentConsole, key, "console");
    NSString *zeroDigest = digest(zeroConsole, key, "console");
    NSString *maxDigest = digest(maxConsole, key, "console");
    if (absentDigest.length != 64 || zeroDigest.length != 64 || maxDigest.length != 64
        || ![absentDigest isEqual:digest(consoleSetIdentity(nil), key, "console")]
        || [absentDigest isEqual:zeroDigest] || [zeroDigest isEqual:maxDigest]) return 1;
    NSString *one = digest(native, key, "domain");
    NSDictionary *reordered = @{@"Placement": @"FillScreen", @"ImageFilePath": @"/synthetic-not-opened/a.png"};
    if (one.length != 64 || ![one isEqual:digest(native, key, "domain")]
        || ![one isEqual:digest(reordered, key, "domain")] || [one isEqual:digest(native, key, "other")]) return 1;
    puts("native-fixtures-ok");
    return 0;
}

static void wipeKey(uint8_t *key, size_t length) {
    // Volatile writes prevent a dead-store optimization on this transient
    // comparison challenge. No dependency on a nonportable libc extension.
    volatile uint8_t *bytes = key;
    while (length > 0) {
        *bytes++ = 0;
        --length;
    }
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        @try {
            if (argc == 2 && strcmp(argv[1], "--fixture-test") == 0) return fixtureTests();
            if (argc != 3 || strcmp(argv[1], "--probe") != 0) return blocked(@"invalid-probe-input");
            char *end = NULL;
            errno = 0;
            long parsed = strtol(argv[2], &end, 10);
            if (errno || !end || *end != '\0' || parsed <= 0 || parsed > INT_MAX) return blocked(@"invalid-probe-input");
            uint8_t key[32] = {0};
            if (fread(key, 1, sizeof(key), stdin) != sizeof(key) || fgetc(stdin) != EOF || ferror(stdin)) {
                wipeKey(key, sizeof(key));
                return blocked(@"invalid-probe-input");
            }
            int result = 1;
            @try {
                result = probe((pid_t)parsed, key);
            } @finally {
                wipeKey(key, sizeof(key));
            }
            return result;
        } @catch (NSException *exception) {
            (void)exception;
            // Do not print exception descriptions: a native object may hold
            // private URLs, configuration or system identifiers.
            return blocked(@"native-probe-failed");
        }
    }
}
