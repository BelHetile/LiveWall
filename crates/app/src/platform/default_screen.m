// Limited single-screen raw-empty native authority. The ordinary per-Space
// adapter remains independent. No setters without a durable Rust-side
// generation, explicit consent and exact current snapshot/target proof.
#import <AppKit/AppKit.h>
#import <ColorSync/ColorSync.h>
#import <CommonCrypto/CommonDigest.h>
#import <ImageIO/ImageIO.h>
#include <fcntl.h>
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
typedef uint32_t (*MainConnectionFn)(void);
typedef CFArrayRef (*CopySpacesFn)(uint32_t);
typedef CFDictionaryRef (*CopyPictureFn)(uint32_t, int32_t, CFStringRef);

typedef struct {
    MainConnectionFn connection;
    CopySpacesFn spaces;
    CopyPictureFn picture;
} ReadApis;

static BOOL loadReadApis(ReadApis *apis) {
    // All callers require the main thread. Keep one bounded symbol lookup
    // for the process; no dlopen on every pending readback.
    static BOOL attempted=NO;static ReadApis cached={0};
    if(attempted){*apis=cached;return cached.connection&&cached.spaces&&cached.picture;}
    attempted=YES;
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
    cached=*apis;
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
static NSDictionary *consoleSetIdentity(id value) {
    if (!value) return @{@"present": @NO};
    int64_t number = -1;
    if (!integer(value, &number) || number < 0 || number > UINT32_MAX) return nil;
    return @{@"present": @YES, @"value": @(number)};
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
    NSDictionary *consoleSet = consoleSetIdentity(session[(__bridge NSString *)kCGSessionConsoleSetKey]);
    if (!consoleSet) return nil;
    // Production IPC consent is not evidence of an awake human operator.
    // Require a positive typed native unlocked flag; absence/unrecognized
    // unlock state is unsupported even if the remaining identity matches.
    id lockFlag = session[@"CGSSessionScreenIsLocked"];
    if (!lockFlag || !boolean(lockFlag, &locked) || locked) return nil;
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


// Exact typed five-field schema observed on the public static Screen route.
// This is not a classification of arbitrary dynamic/system originals.
static BOOL exactKeys(id object, NSArray *keys) {
    return [object isKindOfClass:[NSDictionary class]] && [[NSSet setWithArray:[(NSDictionary *)object allKeys]] isEqual:[NSSet setWithArray:keys]];
}
static BOOL canonicalPath(NSString *path) {
    if (![path isKindOfClass:[NSString class]] || !path.isAbsolutePath) return NO;
    char resolved[PATH_MAX]={0};
    return realpath(path.fileSystemRepresentation,resolved) && [path isEqual:[NSString stringWithUTF8String:resolved]];
}
static NSString *doubleBits(double value) {
    if (!isfinite(value)) return nil;
    uint64_t bits=0;memcpy(&bits,&value,sizeof(bits));
    return [NSString stringWithFormat:@"%016llx",(unsigned long long)bits];
}
static NSDictionary *blackNumber(id value) {
    if (![value isKindOfClass:[NSNumber class]] || CFGetTypeID((__bridge CFTypeRef)value)!=CFNumberGetTypeID()) return nil;
    CFNumberRef number=(__bridge CFNumberRef)value;
    if (CFNumberIsFloatType(number)) { double n=[value doubleValue]; return n==0.0 && isfinite(n)?@{@"kind":@"real",@"bits":doubleBits(n)}:nil; }
    int64_t n=-1;return integer(value,&n)&&n==0?@{@"kind":@"integer",@"bits":@"0"}:nil;
}
static NSDictionary *nativeConfig(NSDictionary *raw,NSString *path) {
    NSString *parent=path.stringByDeletingLastPathComponent;
    if (!exactKeys(raw,@[@"ImageFilePath",@"ChangePath",@"NewChangePath",@"Placement",@"BackgroundColor"])
        || ![raw[@"ImageFilePath"] isEqual:path] || ![raw[@"ChangePath"] isEqual:parent] || ![raw[@"NewChangePath"] isEqual:parent]
        || ![raw[@"Placement"] isEqual:@"Crop"]) return nil;
    NSArray *color=raw[@"BackgroundColor"];if (![color isKindOfClass:[NSArray class]]||color.count!=3)return nil;
    NSMutableArray *typed=[NSMutableArray arrayWithCapacity:3];
    for (id component in color){NSDictionary *number=blackNumber(component);if(!number)return nil;[typed addObject:number];}
    return @{@"image_path":path,@"change_path":parent,@"new_change_path":parent,@"placement":@"Crop",@"background":typed};
}
static NSDictionary *publicOptions(NSDictionary *raw) {
    if (!exactKeys(raw,@[NSWorkspaceDesktopImageScalingKey,NSWorkspaceDesktopImageAllowClippingKey,NSWorkspaceDesktopImageFillColorKey]))return nil;
    int64_t scaling=-1;BOOL clipping=NO;
    if (!integer(raw[NSWorkspaceDesktopImageScalingKey],&scaling)||scaling!=NSImageScaleProportionallyUpOrDown
        || !boolean(raw[NSWorkspaceDesktopImageAllowClippingKey],&clipping)||!clipping)return nil;
    NSColor *color=raw[NSWorkspaceDesktopImageFillColorKey];
    if (![color isKindOfClass:[NSColor class]]||color.type!=NSColorTypeComponentBased)return nil;
    NSColor *rgb=[color colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    if (!rgb||!isfinite(rgb.redComponent)||!isfinite(rgb.greenComponent)||!isfinite(rgb.blueComponent)||!isfinite(rgb.alphaComponent)
        ||fabs(rgb.redComponent)>=1e-8||fabs(rgb.greenComponent)>=1e-8||fabs(rgb.blueComponent)>=1e-8||fabs(rgb.alphaComponent-1)>=1e-8)return nil;
    NSData *archive=[NSKeyedArchiver archivedDataWithRootObject:color requiringSecureCoding:YES error:NULL];
    if (!archive||archive.length==0||archive.length>kMaxReadbackBytes)return nil;
    NSColor *decoded=[NSKeyedUnarchiver unarchivedObjectOfClass:[NSColor class] fromData:archive error:NULL];
    if(![color isEqual:decoded])return nil;
    NSData *profile=color.colorSpace.ICCProfileData;NSInteger count=color.numberOfComponents;
    if(!profile||profile.length==0||profile.length>kMaxReadbackBytes||count!=4||color.colorSpace.colorSpaceModel!=NSColorSpaceModelRGB)return nil;
    CGFloat components[16]={0};[color getComponents:components];
    if(!isfinite(components[0])||!isfinite(components[1])||!isfinite(components[2])||!isfinite(components[3])
        ||fabs(components[0])>=1e-8||fabs(components[1])>=1e-8||fabs(components[2])>=1e-8||fabs(components[3]-1)>=1e-8) {
        return nil;
    }
    NSMutableArray *values=[NSMutableArray arrayWithCapacity:(NSUInteger)count];
    for(NSInteger i=0;i<count;i++){NSString *bits=doubleBits(components[i]);if(!bits)return nil;[values addObject:bits];}
    return @{@"scaling":@(scaling),@"clipping":@(clipping),@"profile":[profile base64EncodedStringWithOptions:0],
             @"components":values,@"model":@(color.colorSpace.colorSpaceModel),@"archive":[archive base64EncodedStringWithOptions:0]};
}
static NSDictionary *normalized(NSDictionary *options) {
    if (![options isKindOfClass:[NSDictionary class]])return nil;
    NSMutableDictionary *copy=[options mutableCopy];[copy removeObjectForKey:@"archive"];return copy;
}
static NSDictionary *decodeOptions(NSDictionary *expected) {
    if (!exactKeys(expected,@[@"scaling",@"clipping",@"profile",@"components",@"model",@"archive"]))return nil;
    int64_t scaling=-1;BOOL clipping=NO;
    if(!integer(expected[@"scaling"],&scaling)||scaling!=NSImageScaleProportionallyUpOrDown||!boolean(expected[@"clipping"],&clipping)||!clipping
        ||![expected[@"archive"] isKindOfClass:[NSString class]]||[expected[@"archive"] length]>2*kMaxReadbackBytes)return nil;
    NSData *archive=[[NSData alloc] initWithBase64EncodedString:expected[@"archive"] options:0];
    if(!archive||archive.length==0||archive.length>kMaxReadbackBytes)return nil;
    NSColor *color=[NSKeyedUnarchiver unarchivedObjectOfClass:[NSColor class] fromData:archive error:NULL];if(!color)return nil;
    NSDictionary *raw=@{NSWorkspaceDesktopImageScalingKey:@(scaling),NSWorkspaceDesktopImageAllowClippingKey:@(clipping),NSWorkspaceDesktopImageFillColorKey:color};
    return [normalized(publicOptions(raw)) isEqual:normalized(expected)]?raw:nil;
}
static BOOL sameNote(const struct stat *a,const struct stat *b) {
    return a->st_dev==b->st_dev&&a->st_ino==b->st_ino&&a->st_uid==b->st_uid&&a->st_mode==b->st_mode&&a->st_nlink==b->st_nlink&&a->st_size==b->st_size
        &&a->st_mtimespec.tv_sec==b->st_mtimespec.tv_sec&&a->st_mtimespec.tv_nsec==b->st_mtimespec.tv_nsec
        &&a->st_ctimespec.tv_sec==b->st_ctimespec.tv_sec&&a->st_ctimespec.tv_nsec==b->st_ctimespec.tv_nsec
        &&a->st_birthtimespec.tv_sec==b->st_birthtimespec.tv_sec&&a->st_birthtimespec.tv_nsec==b->st_birthtimespec.tv_nsec;
}
static BOOL personalPath(NSString *path) {
    NSString *home=NSHomeDirectory();if(!canonicalPath(home)||![path hasPrefix:[home stringByAppendingString:@"/"]])return NO;
    NSArray<NSString*> *parts=[[path substringFromIndex:home.length+1] pathComponents];
    if(parts.count<2||![@[@"Desktop",@"Documents",@"Downloads",@"Pictures"] containsObject:parts[0]])return NO;
    for(NSString *part in parts){NSString *lower=part.lowercaseString;if(!part.length||[part hasPrefix:@"."]||[lower hasSuffix:@".photoslibrary"]||[lower hasSuffix:@".photolibrary"]||[lower hasSuffix:@".app"])return NO;}
    return YES;
}
static BOOL staticPNG(NSData *bytes) {
    const uint8_t *p=bytes.bytes;static const uint8_t sig[]={137,80,78,71,13,10,26,10};
    if(bytes.length<20||memcmp(p,sig,8))return NO;
    size_t off=8;BOOL image=NO;
    while(off+12<=bytes.length){uint32_t len=((uint32_t)p[off]<<24)|((uint32_t)p[off+1]<<16)|((uint32_t)p[off+2]<<8)|p[off+3];if(len>bytes.length-off-12)return NO;const uint8_t *type=p+off+4;
        if(!memcmp(type,"acTL",4)||!memcmp(type,"fcTL",4)||!memcmp(type,"fdAT",4))return NO;
        if(!memcmp(type,"IDAT",4))image=YES;off+=(size_t)len+12;
        if(!memcmp(type,"IEND",4))return len==0&&image&&off==bytes.length;
    }return NO;
}
static NSDictionary *stampValue(NSString *path,const struct stat *note) {
    return @{@"path":path,@"device":@(note->st_dev),@"inode":@(note->st_ino),@"size":@(note->st_size),
        @"mtime_s":@(note->st_mtimespec.tv_sec),@"mtime_ns":@(note->st_mtimespec.tv_nsec),@"ctime_s":@(note->st_ctimespec.tv_sec),@"ctime_ns":@(note->st_ctimespec.tv_nsec),
        @"birth_s":@(note->st_birthtimespec.tv_sec),@"birth_ns":@(note->st_birthtimespec.tv_nsec)};
}
static BOOL stampCurrent(NSString *path,NSDictionary *expected) {
    if(!canonicalPath(path)||![expected isKindOfClass:[NSDictionary class]])return NO;
    int fd=open(path.fileSystemRepresentation,O_RDONLY|O_NOFOLLOW|O_CLOEXEC|O_NONBLOCK);if(fd<0)return NO;
    struct stat note={0},named={0};BOOL ok=fstat(fd,&note)==0&&S_ISREG(note.st_mode)&&note.st_uid==getuid()&&note.st_nlink==1&&lstat(path.fileSystemRepresentation,&named)==0&&sameNote(&note,&named);
    NSDictionary *actual=ok?stampValue(path,&note):nil;close(fd);
    if(!actual)return NO;for(NSString *key in actual)if(![actual[key] isEqual:expected[key]])return NO;
    return YES;
}
static NSDictionary *sourceProof(NSString *path,BOOL personal,NSDictionary *expectedStamp) {
    if(!canonicalPath(path)||(personal&&!personalPath(path))||![expectedStamp isKindOfClass:[NSDictionary class]])return nil;
    NSString *ext=path.pathExtension.lowercaseString;if(![@[@"png",@"jpg",@"jpeg"] containsObject:ext])return nil;
    int fd=open(path.fileSystemRepresentation,O_RDONLY|O_NOFOLLOW|O_CLOEXEC|O_NONBLOCK);if(fd<0)return nil;
    struct stat begin={0},after={0},named={0};
    if(fstat(fd,&begin)!=0||!S_ISREG(begin.st_mode)||begin.st_uid!=getuid()||begin.st_nlink!=1||begin.st_size<=0||begin.st_size>64*1024*1024){close(fd);return nil;}
    NSDictionary *stamp=stampValue(path,&begin);
    // Exact approved inode/stamp before allocating or reading bytes. Never
    // hash a same-name replacement merely to discover the hash differs.
    for(NSString *key in stamp)if(![stamp[key] isEqual:expectedStamp[key]]){close(fd);return nil;}
    NSMutableData *bytes=[NSMutableData dataWithLength:(NSUInteger)begin.st_size];size_t off=0;
    while(off<bytes.length){ssize_t n=pread(fd,(uint8_t*)bytes.mutableBytes+off,bytes.length-off,(off_t)off);if(n<0&&errno==EINTR)continue;if(n<=0){close(fd);return nil;}off+=(size_t)n;}
    BOOL same=fstat(fd,&after)==0&&sameNote(&begin,&after)&&lstat(path.fileSystemRepresentation,&named)==0&&sameNote(&begin,&named)&&canonicalPath(path);close(fd);if(!same)return nil;
    CGImageSourceRef img=CGImageSourceCreateWithData((__bridge CFDataRef)bytes,NULL);if(!img)return nil;CFStringRef t=CGImageSourceGetType(img);
    BOOL png=t&&CFEqual(t,CFSTR("public.png")),jpeg=t&&CFEqual(t,CFSTR("public.jpeg"));
    BOOL valid=CGImageSourceGetCount(img)==1&&((png&&[ext isEqual:@"png"]&&staticPNG(bytes))||(jpeg&&![ext isEqual:@"png"]));
    NSDictionary *props=CFBridgingRelease(valid?CGImageSourceCopyPropertiesAtIndex(img,0,NULL):NULL);int64_t w=0,h=0;
    valid=valid&&integer(props[(__bridge NSString*)kCGImagePropertyPixelWidth],&w)&&integer(props[(__bridge NSString*)kCGImagePropertyPixelHeight],&h)&&w>0&&w<=16384&&h>0&&h<=16384&&w*h<=67108864;
    NSDictionary *thumbOpts=@{(__bridge NSString*)kCGImageSourceCreateThumbnailFromImageAlways:@YES,(__bridge NSString*)kCGImageSourceThumbnailMaxPixelSize:@64,(__bridge NSString*)kCGImageSourceShouldCacheImmediately:@YES};
    CGImageRef thumb=valid?CGImageSourceCreateThumbnailAtIndex(img,0,(__bridge CFDictionaryRef)thumbOpts):NULL;valid=valid&&thumb&&CGImageSourceGetStatusAtIndex(img,0)==kCGImageStatusComplete;if(thumb)CGImageRelease(thumb);CFRelease(img);if(!valid)return nil;
    uint8_t hash[CC_SHA256_DIGEST_LENGTH]={0};CC_SHA256(bytes.bytes,(CC_LONG)bytes.length,hash);char hex[65]={0};for(size_t i=0;i<32;i++)snprintf(hex+i*2,3,"%02x",hash[i]);
    return @{@"stamp":stamp,@"sha256":[NSString stringWithUTF8String:hex],@"kind":png?@"png":@"jpeg"};
}
// Do not open the original media until the Rust owner has checked the
// returned exact path against all managed/private roots. This first proof
// contains only the native/public configuration/path/authority.
static NSDictionary *picture(ReadApis apis,pid_t pid,NSString *expected,NSDictionary *expectedAuthority) {
    NSScreen *screen=nil;NSString *reason=nil;NSDictionary *before=authority(apis,pid,&screen,&reason);
    if(!before||(expectedAuthority&&![before isEqual:expectedAuthority]))return nil;
    uint32_t display=[before[@"display_number"] unsignedIntValue];CFDictionaryRef copy=apis.picture(display,0,CFSTR(""));
    if(!copy)return nil;if(CFGetTypeID(copy)!=CFDictionaryGetTypeID()){CFRelease(copy);return nil;}
    NSDictionary *raw=CFBridgingRelease(copy);NSURL *url=[NSWorkspace.sharedWorkspace desktopImageURLForScreen:screen];
    NSDictionary *options=[NSWorkspace.sharedWorkspace desktopImageOptionsForScreen:screen];
    NSString *path=raw[@"ImageFilePath"];
    if(![path isKindOfClass:[NSString class]]|| (expected&&![path isEqual:expected]) || !url.isFileURL||![url.path isEqual:path]||![url.absoluteString isEqual:[NSURL fileURLWithPath:path].absoluteString])return nil;
    NSDictionary *native=nativeConfig(raw,path),*public=publicOptions(options);if(!native||!public||!canonicalPath(path))return nil;
    NSScreen *again=nil;NSDictionary *after=authority(apis,pid,&again,&reason);
    return [before isEqual:after]?@{@"authority":before,@"native":native,@"options":public,@"url":url.absoluteString,@"path":path}:nil;
}
static NSDictionary *observe(ReadApis apis,pid_t pid,NSString *expected,BOOL personal,NSDictionary *expectedAuthority,NSDictionary *stamp) {
    NSDictionary *first=picture(apis,pid,expected,expectedAuthority);
    if(!first)return nil;
    NSDictionary *source=sourceProof(first[@"path"],personal,stamp);
    // Repeat actual native/public picture after hashing to catch a changed
    // wallpaper with unchanged session/Space. Ignore only archive byte
    // ordering; the normalized option/profile and every native field match.
    NSDictionary *after=source?picture(apis,pid,expected,first[@"authority"]):nil;
    NSMutableDictionary *a=[first mutableCopy],*b=[after mutableCopy];a[@"options"]=normalized(first[@"options"]);b[@"options"]=normalized(after[@"options"]);
    if(!source||!after||![a isEqual:b]||!stampCurrent(first[@"path"],source[@"stamp"]))return nil;
    NSMutableDictionary *snapshot=[after mutableCopy];[snapshot removeObjectForKey:@"path"];snapshot[@"source"]=source;
    return snapshot;
}
static NSDictionary *snapshotValue(NSDictionary *value) {
    if(!exactKeys(value,@[@"authority",@"native",@"options",@"url",@"source"]))return nil;
    NSMutableDictionary *copy=[value mutableCopy];NSDictionary *n=normalized(value[@"options"]);if(!n)return nil;copy[@"options"]=n;return copy;
}

typedef struct { uint8_t *bytes; size_t length; } LWDefaultBuffer;
static int output(id value,LWDefaultBuffer *out) {
    if(!out)return 0;out->bytes=NULL;out->length=0;
    NSData *data=value?[NSJSONSerialization dataWithJSONObject:value options:NSJSONWritingSortedKeys error:NULL]:nil;
    if(!data||data.length==0||data.length>8*1024*1024)return 0;
    uint8_t *bytes=malloc(data.length);if(!bytes)return 0;memcpy(bytes,data.bytes,data.length);out->bytes=bytes;out->length=data.length;return 1;
}
void lw_default_free(uint8_t *bytes){free(bytes);}
static NSDictionary *decodeWire(const uint8_t *bytes,size_t length) {
    if(!bytes||length==0||length>8*1024*1024)return nil;
    id value=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:bytes length:length] options:0 error:NULL];
    return [value isKindOfClass:[NSDictionary class]]?value:nil;
}
int lw_default_prove(const char *path, int personal,const uint8_t *stamp,size_t length,LWDefaultBuffer *out) {
    @autoreleasepool{@try{return output(path?sourceProof([NSString stringWithUTF8String:path],personal!=0,decodeWire(stamp,length)):nil,out);}@catch(__unused NSException *e){return 0;}}
}
int lw_default_peek(int32_t pid,LWDefaultBuffer *out) {
    @autoreleasepool{@try{
        if(!NSThread.isMainThread)return 0;ReadApis apis={0};if(!loadReadApis(&apis))return 0;
        NSDictionary *first=picture(apis,pid,nil,nil);
        if(!first||!personalPath(first[@"path"]))return 0;
        return output(@{@"authority":first[@"authority"],@"path":first[@"path"]},out);
    }@catch(__unused NSException *e){return 0;}}
}
int lw_default_observe(int32_t pid,const char *path,int personal,const uint8_t *stamp,size_t length,LWDefaultBuffer *out) {
    @autoreleasepool{@try{
        if(!NSThread.isMainThread||!path)return 0;
        ReadApis apis={0};if(!loadReadApis(&apis))return 0;
        return output(observe(apis,pid,[NSString stringWithUTF8String:path],personal!=0,nil,decodeWire(stamp,length)),out);
    }@catch(__unused NSException *e){return 0;}}
}
// Caller has durably saved the exact pending generation and target lease.
// Revalidate full last snapshot + target file + authority immediately before a
// sole public native setter. 0 means definitely not called; 1 invoked with
// accepted API result; 2 invoked/uncertain, never a confirmation.
int lw_default_set(int32_t pid,const uint8_t *request,size_t length) {
    @autoreleasepool{BOOL attempted=NO;@try{
        if(!NSThread.isMainThread||!request||length==0||length>8*1024*1024)return 0;
        NSDictionary *r=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:request length:length] options:0 error:NULL];
        if(!exactKeys(r,@[@"current",@"target",@"options",@"restoring"]))return 0;
        BOOL restoring=NO;if(!boolean(r[@"restoring"],&restoring))return 0;
        NSDictionary *current=r[@"current"],*target=r[@"target"],*auth=current[@"authority"];
        NSString *currentPath=current[@"source"][@"stamp"][@"path"],*targetPath=target[@"stamp"][@"path"];
        if(![currentPath isKindOfClass:[NSString class]]||![targetPath isKindOfClass:[NSString class]])return 0;
        ReadApis apis={0};if(!loadReadApis(&apis))return 0;
        NSDictionary *options=decodeOptions(r[@"options"]);
        if(!options||![sourceProof(targetPath,restoring,target[@"stamp"]) isEqual:target])return 0;
        NSDictionary *now=observe(apis,pid,currentPath,NO,auth,current[@"source"][@"stamp"]);
        if(!now||![snapshotValue(now) isEqual:snapshotValue(current)])return 0;
        NSScreen *screen=nil;NSString *reason=nil;
        if(!stampCurrent(targetPath,target[@"stamp"])||![authority(apis,pid,&screen,&reason) isEqual:auth]||NSProcessInfo.processInfo.thermalState>NSProcessInfoThermalStateFair)return 0;
        NSURL *url=[NSURL fileURLWithPath:targetPath];NSError *error=nil;
        attempted=YES;BOOL accepted=[NSWorkspace.sharedWorkspace setDesktopImageURL:url forScreen:screen options:options error:&error];
        return accepted?1:2;
    }@catch(__unused NSException *e){return attempted?2:0;}}
}

// Read-only all-display topology inventory, independent of the static setter.
// No wallpaper/URL/media reads, native setters, windows, CGS pins or other mutations.
#define LW_MULTI_MAX_DISPLAYS 4
#define LW_MULTI_MAX_SPACES 16

typedef struct { MainConnectionFn connection; CopySpacesFn spaces; } LWMultiReadApis;
static BOOL multiLoadReadApis(LWMultiReadApis *apis) {
    // CoreGraphics read symbols only; main-thread process-lifetime cache.
    static BOOL attempted=NO;static LWMultiReadApis cache={0};
    if (!attempted) {
        attempted=YES;void *graphics=dlopen("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics",RTLD_LAZY|RTLD_LOCAL);
        if(graphics){cache.connection=(MainConnectionFn)dlsym(graphics,"CGSMainConnectionID");cache.spaces=(CopySpacesFn)dlsym(graphics,"CGSCopyManagedDisplaySpaces");}
    }
    *apis=cache;return cache.connection&&cache.spaces;
}
static NSString *multiUUID(id raw) {
    if (![raw isKindOfClass:[NSString class]]||[raw length]!=36) return nil;
    NSString *uuid=uuidString(raw);
    return uuid&&![uuid isEqualToString:@"00000000-0000-0000-0000-000000000000"]?uuid:nil;
}
static NSString *multiPhysicalUUID(CGDirectDisplayID display) {
    CFUUIDRef raw=CGDisplayCreateUUIDFromDisplayID(display);if(!raw)return nil;
    CFStringRef text=CFUUIDCreateString(NULL,raw);CFRelease(raw);
    return text?multiUUID(CFBridgingRelease(text)):nil;
}
// Independently prove the entire public physical inventory. This geometry is
// actual AppKit window frame, not CGDisplayBounds or physical pixel dimensions.
// A single-screen witness is not new renderer, Space or native setter authority.
static NSArray *multiPhysical(NSString **reason) {
    CGDirectDisplayID online[LW_MULTI_MAX_DISPLAYS+1]={0},active[LW_MULTI_MAX_DISPLAYS+1]={0};
    uint32_t onlineCount=0,activeCount=0;
    if(CGGetOnlineDisplayList(LW_MULTI_MAX_DISPLAYS+1,online,&onlineCount)!=kCGErrorSuccess
        ||CGGetActiveDisplayList(LW_MULTI_MAX_DISPLAYS+1,active,&activeCount)!=kCGErrorSuccess){*reason=@"display-unverified";return nil;}
    if(onlineCount>LW_MULTI_MAX_DISPLAYS||activeCount>LW_MULTI_MAX_DISPLAYS){*reason=@"display-limit";return nil;}
    if(!onlineCount||!activeCount){*reason=@"inactive-display";return nil;}
    NSMutableSet *onlineIDs=[NSMutableSet set],*activeIDs=[NSMutableSet set];
    for(uint32_t i=0;i<onlineCount;i++){
        if(!online[i]||[onlineIDs containsObject:@(online[i])]){*reason=@"display-unverified";return nil;}
        [onlineIDs addObject:@(online[i])];
        if(CGDisplayIsInMirrorSet(online[i])||CGDisplayMirrorsDisplay(online[i])!=kCGNullDirectDisplay){*reason=@"mirrored-display";return nil;}
        if(CGDisplayIsAsleep(online[i])){*reason=@"asleep-display";return nil;}
    }
    for(uint32_t i=0;i<activeCount;i++){
        if(!active[i]||[activeIDs containsObject:@(active[i])]){*reason=@"display-unverified";return nil;}
        [activeIDs addObject:@(active[i])];
    }
    if(![onlineIDs isEqualToSet:activeIDs]){*reason=@"inactive-display";return nil;}
    NSArray<NSScreen*> *screens=NSScreen.screens;CGDirectDisplayID primary=CGMainDisplayID();
    if(!primary||![onlineIDs containsObject:@(primary)]||screens.count!=onlineCount){*reason=@"display-unverified";return nil;}
    NSMutableDictionary *byUUID=[NSMutableDictionary dictionary];NSMutableSet *screenIDs=[NSMutableSet set];
    for(NSScreen *screen in screens){
        int64_t n=0;if(!integer(screen.deviceDescription[@"NSScreenNumber"],&n)||n<=0||n>UINT32_MAX
            ||![onlineIDs containsObject:@(n)]||[screenIDs containsObject:@(n)]){*reason=@"display-unverified";return nil;}
        [screenIDs addObject:@(n)];NSString *uuid=multiPhysicalUUID((CGDirectDisplayID)n);
        if(!uuid||byUUID[uuid]){*reason=@"display-unverified";return nil;}
        NSRect f=screen.frame;CGFloat scale=screen.backingScaleFactor;
        if(!isfinite(f.origin.x)||!isfinite(f.origin.y)||!isfinite(f.size.width)||!isfinite(f.size.height)
            ||!isfinite(scale)||f.size.width<=0||f.size.height<=0||scale<=0){*reason=@"display-unverified";return nil;}
        byUUID[uuid]=@{@"physical_uuid":uuid,@"display_number":@(n),@"primary":@(n==primary),
            @"online":@YES,@"active":@YES,@"awake":@YES,@"mirrored":@NO,
            @"geometry":@{@"x":@(f.origin.x),@"y":@(f.origin.y),@"width":@(f.size.width),@"height":@(f.size.height),@"scale":@(scale)}};
    }
    if(![screenIDs isEqualToSet:onlineIDs]){*reason=@"display-unverified";return nil;}
    NSMutableArray *ordered=[NSMutableArray arrayWithCapacity:onlineCount];
    for(NSString *uuid in [[byUUID allKeys] sortedArrayUsingSelector:@selector(compare:)])[ordered addObject:byUUID[uuid]];
    return ordered;
}
// A separately typed *absent* lock key may support only legacy live overlays
// with positive foreground GUI/owner/epoch proof. False login/console, wrong
// owner, malformed flags, remote sessions and explicit locked never qualify.
typedef enum { LWMultiLockInvalid,LWMultiLockAbsent,LWMultiLocked,LWMultiUnlocked } LWMultiLockState;
static BOOL multiBoolean(id value,BOOL *out) {
    if(!value||CFGetTypeID((__bridge CFTypeRef)value)!=CFBooleanGetTypeID())return NO;
    *out=CFBooleanGetValue((__bridge CFBooleanRef)value);return YES;
}
static NSDictionary *multiForeground(LWMultiLockState *state) {
    *state=LWMultiLockInvalid;
    if(getuid()==0||getuid()!=geteuid())return nil;
    struct stat consoleOwner={0};if(stat("/dev/console",&consoleOwner)!=0||consoleOwner.st_uid!=getuid())return nil;
    CFDictionaryRef raw=CGSessionCopyCurrentDictionary();if(!raw)return nil;
    if(CFGetTypeID(raw)!=CFDictionaryGetTypeID()){CFRelease(raw);return nil;}
    NSDictionary *session=CFBridgingRelease(raw);BOOL onConsole=NO,login=NO,locked=NO;int64_t user=-1;
    if(!multiBoolean(session[(__bridge NSString*)kCGSessionOnConsoleKey],&onConsole)||!onConsole
        ||!multiBoolean(session[(__bridge NSString*)kCGSessionLoginDoneKey],&login)||!login
        ||!integer(session[(__bridge NSString*)kCGSessionUserIDKey],&user)||user!=(int64_t)getuid())return nil;
    NSDictionary *console=consoleSetIdentity(session[(__bridge NSString*)kCGSessionConsoleSetKey]);if(!console)return nil;
    SecuritySessionId loginID=noSecuritySession;SessionAttributeBits flags=0;
    if(SessionGetInfo(callerSecuritySession,&loginID,&flags)!=errSecSuccess||loginID==noSecuritySession
        ||loginID==callerSecuritySession||!(flags&sessionHasGraphicAccess)||(flags&(sessionIsRoot|sessionIsRemote)))return nil;
    id lock=session[@"CGSSessionScreenIsLocked"];
    if(!lock)*state=LWMultiLockAbsent;
    else if(!multiBoolean(lock,&locked))return nil;
    else if(locked){*state=LWMultiLocked;return nil;}
    else *state=LWMultiUnlocked;
    return @{@"login":@(loginID),@"user":@(user),@"console":console};
}
static NSDictionary *multiAuthority(LWMultiReadApis apis,pid_t pid,LWMultiLockState *state) {
    NSDictionary *gui=multiForeground(state);if(!gui)return nil;
    NSString *boot=bootEpoch();NSDictionary *server=windowServerEpoch(pid);uint32_t connection=apis.connection();
    LWMultiLockState afterState=LWMultiLockInvalid;NSDictionary *after=multiForeground(&afterState);
    if(!boot||!server||!connection||![gui isEqual:after]||*state!=afterState){*state=LWMultiLockInvalid;return nil;}
    return @{@"boot":boot,@"gui":gui,@"windowserver":server,@"connection":@(connection)};
}
static NSString *multiSpaceUUID(id raw) {
    if(![raw isKindOfClass:[NSString class]])return nil;
    if([raw length]==0)return @""; // raw empty is observational only
    // Canonical identity is parsed separately. Preserve exact observed spelling
    // so old raw-key assignments are never silently remapped to this Space.
    return multiUUID(raw)?raw:nil;
}
static NSString *multiKind(id raw) {
    int64_t n=-1;if(!integer(raw,&n))return nil;
    if(n==0)return @"user";if(n==2)return @"system";if(n==4)return @"fullscreen";
    return nil; // never coerce unknown type to User
}
static NSDictionary *multiSpace(id object,BOOL current) {
    if(![object isKindOfClass:[NSDictionary class]])return nil;
    NSDictionary *row=object;int64_t n=0;NSString *uuid=multiSpaceUUID(row[@"uuid"]);
    if(!uuid||!integer(row[@"id64"],&n)||n<=0)return nil;
    NSString *kind=row[@"type"]?multiKind(row[@"type"]):nil;
    if((!current||row[@"type"])&&!kind)return nil;
    id type=kind?(id)kind:[NSNull null];return @{@"raw_uuid":uuid,@"space_number":@(n),@"kind":type};
}
static NSDictionary *multiTopology(NSDictionary *display) {
    NSArray *spaces=display[@"Spaces"];
    if(![spaces isKindOfClass:[NSArray class]]||spaces.count==0||spaces.count>LW_MULTI_MAX_SPACES)return nil;
    NSDictionary *current=multiSpace(display[@"Current Space"],YES);if(!current)return nil;
    NSMutableDictionary *byNumber=[NSMutableDictionary dictionary];NSMutableSet *uuids=[NSMutableSet set];
    for(id object in spaces){
        NSDictionary *row=multiSpace(object,NO);if(!row)return nil;
        NSNumber *number=row[@"space_number"];NSString *uuid=row[@"raw_uuid"];
        NSString *canonical=[uuid length]?multiUUID(uuid):nil;
        if(byNumber[number]||(canonical&&[uuids containsObject:canonical]))return nil;
        if(canonical)[uuids addObject:canonical];
        byNumber[number]=row;
    }
    NSDictionary *matched=byNumber[current[@"space_number"]];
    if(!matched||![matched[@"raw_uuid"] isEqual:current[@"raw_uuid"]]
        ||(current[@"kind"]!=[NSNull null]&&![current[@"kind"] isEqual:matched[@"kind"]]))return nil;
    NSMutableArray *ordered=[NSMutableArray arrayWithCapacity:spaces.count];
    for(NSNumber *number in [[byNumber allKeys] sortedArrayUsingSelector:@selector(compare:)])[ordered addObject:byNumber[number]];
    return @{@"current":current,@"spaces":ordered};
}
// Never omit an invalid peer/Space row. Require the exact complete set.
static NSArray *multiSnapshot(LWMultiReadApis apis,NSDictionary *authority,NSArray *physical) {
    CFArrayRef raw=apis.spaces([authority[@"connection"] unsignedIntValue]);if(!raw)return nil;
    if(CFGetTypeID(raw)!=CFArrayGetTypeID()){CFRelease(raw);return nil;}
    NSArray *entries=CFBridgingRelease(raw);if(entries.count!=physical.count||entries.count>LW_MULTI_MAX_DISPLAYS)return nil;
    NSMutableDictionary *known=[NSMutableDictionary dictionary],*found=[NSMutableDictionary dictionary];
    for(NSDictionary *row in physical)known[row[@"physical_uuid"]]=row;
    for(id object in entries){
        if(![object isKindOfClass:[NSDictionary class]])return nil;
        NSDictionary *entry=object;NSString *uuid=multiUUID(entry[@"Display Identifier"]);
        if(!uuid||!known[uuid]||found[uuid])return nil;
        NSDictionary *topology=multiTopology(entry);if(!topology)return nil;found[uuid]=topology;
    }
    if(found.count!=known.count)return nil;
    NSMutableArray *result=[NSMutableArray arrayWithCapacity:physical.count];
    for(NSDictionary *row in physical)[result addObject:@{@"physical":row,@"topology":found[row[@"physical_uuid"]]}];
    return result;
}
static int multiRefused(NSString *reason,LWDefaultBuffer *out) {
    return output(@{@"status":@"refused",@"reason":reason,@"legacy":[NSNull null]},out);
}
// Exact missing lock key, positive GUI/owner + boot/WindowServer/CGS epoch,
// and repeat physical/authority bracket. Never grants new renderer/pin/target.
static int multiLegacyWitness(LWMultiReadApis apis,pid_t pid,NSArray *physical,NSDictionary *before,LWDefaultBuffer *out) {
    if(physical.count==1){
        LWMultiLockState middle=LWMultiLockInvalid,after=LWMultiLockInvalid;NSString *reason=nil;
        NSDictionary *first=multiAuthority(apis,pid,&middle);
        NSArray *second=multiPhysical(&reason);NSDictionary *last=multiAuthority(apis,pid,&after);
        if(middle==LWMultiLockAbsent&&after==LWMultiLockAbsent&&[before isEqual:first]
            &&[before isEqual:last]&&[physical isEqual:second]){
            NSDictionary *legacy=@{@"physical":physical[0],@"authority":before,@"lock":@"absent"};
            return output(@{@"status":@"refused",@"reason":@"lock-unverified",@"legacy":legacy},out);
        }
        return multiRefused(@"snapshot-changed",out);
    }
    return multiRefused(@"lock-unverified",out);
}
int lw_multi_display_snapshot(int32_t pid,LWDefaultBuffer *out) {
    @autoreleasepool {@try {
        if(!NSThread.isMainThread)return 0;
        NSString *reason=nil;NSArray *physical=multiPhysical(&reason);
        if(!physical)return multiRefused(reason?:@"display-unverified",out);
        LWMultiReadApis apis={0};
        if(!multiLoadReadApis(&apis))return multiRefused(@"topology-unverified",out);
        LWMultiLockState lock=LWMultiLockInvalid;
        NSDictionary *before=multiAuthority(apis,pid,&lock);
        if(lock==LWMultiLocked)return multiRefused(@"locked-session",out);
        if(!before)return multiRefused(@"authority-unverified",out);
        if(lock==LWMultiLockAbsent)return multiLegacyWitness(apis,pid,physical,before,out);
        if(lock!=LWMultiUnlocked)return multiRefused(@"authority-unverified",out);
        NSArray *first=multiSnapshot(apis,before,physical);
        if(!first)return multiRefused(@"topology-unverified",out);
        LWMultiLockState middleLock=LWMultiLockInvalid;
        NSDictionary *middle=multiAuthority(apis,pid,&middleLock);NSArray *again=multiPhysical(&reason);
        if(middleLock!=LWMultiUnlocked||![before isEqual:middle]||![physical isEqual:again])return multiRefused(@"snapshot-changed",out);
        NSArray *second=multiSnapshot(apis,middle,again);LWMultiLockState afterLock=LWMultiLockInvalid;
        NSDictionary *after=multiAuthority(apis,pid,&afterLock);
        NSArray *finalPhysical=multiPhysical(&reason);LWMultiLockState finalLock=LWMultiLockInvalid;
        NSDictionary *finalAuthority=multiAuthority(apis,pid,&finalLock);
        if(afterLock!=LWMultiUnlocked||finalLock!=LWMultiUnlocked||![first isEqual:second]
            ||![before isEqual:after]||![physical isEqual:finalPhysical]||![before isEqual:finalAuthority])
            return multiRefused(@"snapshot-changed",out);
        id single=physical.count==1?physical[0]:[NSNull null];
        return output(@{@"status":@"snapshot",@"authority":before,@"displays":first,@"single":single},out);
    }@catch(__unused NSException *e){return 0;}}
}
