#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <Security/AuthSession.h>
#include <dlfcn.h>
#include <libproc.h>
#include <math.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/proc.h>
#include <sys/stat.h>
#include <sys/sysctl.h>
#include <unistd.h>
typedef uint32_t (*MainConnectionFn)(void);
typedef CFArrayRef (*CopySpacesFn)(uint32_t);
static BOOL integer(id value, int64_t *out) {
    if (![value isKindOfClass:[NSNumber class]] || CFGetTypeID((__bridge CFTypeRef)value) != CFNumberGetTypeID()) return NO;
    CFNumberRef number = (__bridge CFNumberRef)value;
    return !CFNumberIsFloatType(number) && CFNumberGetValue(number, kCFNumberSInt64Type, out);
}

static NSString *uuidString(id value) {
    if (![value isKindOfClass:[NSString class]]) return nil;
    return [[NSUUID alloc] initWithUUIDString:(NSString *)value].UUIDString;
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

// macOS runs one WindowServer for all sessions. None of them or two are no answer.
int32_t lw_window_server_pid(void) {
    int query[] = {CTL_KERN, KERN_PROC, KERN_PROC_ALL};
    for (int attempt = 0; attempt < 3; attempt++) {
        size_t size = 0;
        if (sysctl(query, 3, NULL, &size, NULL, 0) != 0) return 0;
        // Other processes may start between the two calls.
        size += 64 * sizeof(struct kinfo_proc);
        struct kinfo_proc *rows = malloc(size);
        if (!rows) return 0;
        BOOL read = sysctl(query, 3, rows, &size, NULL, 0) == 0;
        pid_t found = 0;
        for (size_t i = 0; read && i < size / sizeof(*rows); i++) {
            if (strncmp(rows[i].kp_proc.p_comm, "WindowServer", sizeof(rows[i].kp_proc.p_comm)) != 0) continue;
            found = found ? -1 : rows[i].kp_proc.p_pid;
        }
        free(rows);
        if (read) return found > 0 ? found : 0;
    }
    return 0;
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

typedef struct { uint8_t *bytes; size_t length; } LWDisplayBuffer;
static int output(id value,LWDisplayBuffer *out) {
    if(!out)return 0;out->bytes=NULL;out->length=0;
    NSData *data=value?[NSJSONSerialization dataWithJSONObject:value options:NSJSONWritingSortedKeys error:NULL]:nil;
    if(!data||data.length==0||data.length>8*1024*1024)return 0;
    uint8_t *bytes=malloc(data.length);if(!bytes)return 0;memcpy(bytes,data.bytes,data.length);out->bytes=bytes;out->length=data.length;return 1;
}
void lw_multi_display_free(uint8_t *bytes){free(bytes);}
// No wallpaper/URL/media reads, native setters, windows or other mutations.
typedef struct { MainConnectionFn connection; CopySpacesFn spaces; } LWMultiReadApis;
static LWMultiReadApis multiReadApis(void) {
    // CoreGraphics read symbols only; main-thread process-lifetime cache.
    static BOOL attempted=NO;static LWMultiReadApis cache={0};
    if (!attempted) {
        attempted=YES;void *graphics=dlopen("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics",RTLD_LAZY|RTLD_LOCAL);
        if(graphics){cache.connection=(MainConnectionFn)dlsym(graphics,"CGSMainConnectionID");cache.spaces=(CopySpacesFn)dlsym(graphics,"CGSCopyManagedDisplaySpaces");}
    }
    return cache;
}
static NSString *multiUUID(id raw) {
    if (![raw isKindOfClass:[NSString class]]||[raw length]!=36) return nil;
    NSString *uuid=uuidString(raw).lowercaseString;
    return uuid&&![uuid isEqualToString:@"00000000-0000-0000-0000-000000000000"]?uuid:nil;
}
static NSString *multiPhysicalUUID(CGDirectDisplayID display) {
    CFUUIDRef raw=CGDisplayCreateUUIDFromDisplayID(display);if(!raw)return nil;
    CFStringRef text=CFUUIDCreateString(NULL,raw);CFRelease(raw);
    return text?multiUUID(CFBridgingRelease(text)):nil;
}
// One row per screen of AppKit, the primary one first. Mirrored displays are one screen, and a sleeping one still
// counts. The geometry is the one of windows, not CGDisplayBounds. A screen that makes no sense is left out alone.
static NSArray *multiScreens(void) {
    NSMutableArray *rows=[NSMutableArray array];NSMutableSet *known=[NSMutableSet set];
    for(NSScreen *screen in NSScreen.screens){
        int64_t n=0;if(!integer(screen.deviceDescription[@"NSScreenNumber"],&n)||n<=0||n>UINT32_MAX)continue;
        NSString *uuid=multiPhysicalUUID((CGDirectDisplayID)n);NSRect f=screen.frame;CGFloat scale=screen.backingScaleFactor;
        if(!uuid||[known containsObject:uuid]||[known containsObject:@(n)]||!isfinite(f.origin.x)||!isfinite(f.origin.y)
            ||!isfinite(f.size.width)||!isfinite(f.size.height)||!isfinite(scale)||f.size.width<=0||f.size.height<=0||scale<=0)continue;
        [known addObject:uuid];[known addObject:@(n)];
        // A comparison is an int in Objective-C and would be boxed as 1, not as true.
        [rows addObject:@{@"physical_uuid":uuid,@"display_number":@(n),@"primary":rows.count==0?@YES:@NO,
            @"geometry":@{@"x":@(f.origin.x),@"y":@(f.origin.y),@"width":@(f.size.width),@"height":@(f.size.height),@"scale":@(scale)}}];
    }
    return rows;
}
// macOS publishes the lock key only while the screen is locked: absent means
// unlocked. False login/console, wrong owner, malformed flags, remote sessions
// and explicit locked never qualify.
static BOOL multiBoolean(id value,BOOL *out) {
    if(!value||CFGetTypeID((__bridge CFTypeRef)value)!=CFBooleanGetTypeID())return NO;
    *out=CFBooleanGetValue((__bridge CFBooleanRef)value);return YES;
}
static NSDictionary *multiForeground(void) {
    if(getuid()==0||getuid()!=geteuid())return nil;
    struct stat consoleOwner={0};if(stat("/dev/console",&consoleOwner)!=0||consoleOwner.st_uid!=getuid())return nil;
    CFDictionaryRef raw=CGSessionCopyCurrentDictionary();if(!raw)return nil;
    if(CFGetTypeID(raw)!=CFDictionaryGetTypeID()){CFRelease(raw);return nil;}
    NSDictionary *session=CFBridgingRelease(raw);BOOL onConsole=NO,login=NO,locked=NO;int64_t user=-1;
    if(!multiBoolean(session[(__bridge NSString*)kCGSessionOnConsoleKey],&onConsole)||!onConsole
        ||!multiBoolean(session[(__bridge NSString*)kCGSessionLoginDoneKey],&login)||!login
        ||!integer(session[(__bridge NSString*)kCGSessionUserIDKey],&user)||user!=(int64_t)getuid())return nil;
    id lock=session[@"CGSSessionScreenIsLocked"];if(lock&&(!multiBoolean(lock,&locked)||locked))return nil;
    NSDictionary *console=consoleSetIdentity(session[(__bridge NSString*)kCGSessionConsoleSetKey]);if(!console)return nil;
    SecuritySessionId loginID=noSecuritySession;SessionAttributeBits flags=0;
    if(SessionGetInfo(callerSecuritySession,&loginID,&flags)!=errSecSuccess||loginID==noSecuritySession
        ||loginID==callerSecuritySession||!(flags&sessionHasGraphicAccess)||(flags&(sessionIsRoot|sessionIsRemote)))return nil;
    return @{@"login":@(loginID),@"user":@(user),@"console":console};
}
// Who owns the screen right now. Only the system picture needs this proof, live windows are shown without it.
static NSDictionary *multiAuthority(LWMultiReadApis apis,pid_t pid) {
    NSDictionary *gui=pid>0?multiForeground():nil;if(!gui)return nil;
    NSString *boot=bootEpoch();NSDictionary *server=windowServerEpoch(pid);uint32_t connection=apis.connection?apis.connection():0;
    if(!boot||!server||!connection)return nil;
    return @{@"boot":boot,@"gui":gui,@"windowserver":server,@"connection":@(connection)};
}
static NSDictionary *multiSpace(id object) {
    if(![object isKindOfClass:[NSDictionary class]])return nil;
    NSDictionary *row=object;int64_t n=0,type=0;NSString *uuid=row[@"uuid"];
    if(![uuid isKindOfClass:[NSString class]]||!integer(row[@"id64"],&n)||n<=0)return nil;
    // The first desktop of a display has an empty name. The spelling stays as observed, saved wallpapers use it as a key.
    if(uuid.length&&!multiUUID(uuid))return nil;
    if(row[@"type"]&&!integer(row[@"type"],&type))return nil;
    return @{@"raw_uuid":uuid,@"space_number":@(n),@"kind":type==0?@"user":type==4?@"fullscreen":@"system"};
}
// The desktops of a display in the order of Mission Control, or nil while the current one is not among them.
static NSDictionary *multiTopology(NSDictionary *display) {
    NSArray *spaces=display[@"Spaces"];NSDictionary *current=multiSpace(display[@"Current Space"]);
    if(![spaces isKindOfClass:[NSArray class]]||!current)return nil;
    NSMutableArray *rows=[NSMutableArray arrayWithCapacity:spaces.count];NSMutableSet *known=[NSMutableSet set];BOOL found=NO;
    for(id object in spaces){
        NSDictionary *row=multiSpace(object);if(!row)continue;
        NSString *name=[row[@"raw_uuid"] lowercaseString];
        if([known containsObject:row[@"space_number"]]||[known containsObject:name])continue;
        [known addObject:row[@"space_number"]];[known addObject:name];[rows addObject:row];
        if([row[@"space_number"] isEqual:current[@"space_number"]])found=YES;
    }
    return found?@{@"current":current[@"space_number"],@"spaces":rows}:nil;
}
// Desktops by display. "Main" stands for all displays while they do not have separate Spaces.
static NSDictionary *multiTopologies(LWMultiReadApis apis) {
    uint32_t connection=apis.connection?apis.connection():0;
    CFArrayRef raw=connection&&apis.spaces?apis.spaces(connection):NULL;if(!raw)return nil;
    if(CFGetTypeID(raw)!=CFArrayGetTypeID()){CFRelease(raw);return nil;}
    NSMutableDictionary *found=[NSMutableDictionary dictionary];
    for(id object in (NSArray *)CFBridgingRelease(raw)){
        if(![object isKindOfClass:[NSDictionary class]])continue;
        id name=object[@"Display Identifier"];NSString *key=[name isEqual:@"Main"]?name:multiUUID(name);
        NSDictionary *topology=key&&!found[key]?multiTopology(object):nil;if(topology)found[key]=topology;
    }
    return found;
}

int lw_multi_display_snapshot(int32_t pid,LWDisplayBuffer *out) {
    @autoreleasepool {@try {
        if(!NSThread.isMainThread)return 0;
        LWMultiReadApis apis=multiReadApis();NSDictionary *before=multiAuthority(apis,pid);
        NSArray *screens=multiScreens();NSDictionary *topologies=multiTopologies(apis);
        NSMutableArray *rows=[NSMutableArray arrayWithCapacity:screens.count];
        for(NSDictionary *screen in screens){
            NSMutableDictionary *row=[screen mutableCopy];id topology=topologies[screen[@"physical_uuid"]]?:topologies[@"Main"];
            row[@"topology"]=topology?:[NSNull null];[rows addObject:row];
        }
        // Displays that change right now are read again a moment later.
        if(!rows.count||![screens isEqual:multiScreens()])return 0;
        id authority=before&&[before isEqual:multiAuthority(apis,pid)]?(id)before:[NSNull null];
        return output(@{@"authority":authority,@"displays":rows},out);
    }@catch(__unused NSException *e){return 0;}}
}
