// Test-only, separately authorized public single-Screen A/B/original trial.
// Share the proven read-only authority exactly; the standalone reader itself
// remains unchanged and cannot access this setter or recovery journal.
#define main readonly_probe_entry
#include "qa-default-space-probe.m"
#undef main
#import <ImageIO/ImageIO.h>
#import <CommonCrypto/CommonDigest.h>
#include <fcntl.h>

static const size_t kMaxJournal = 8 * 1024 * 1024;
static const size_t kMaxImage = 64 * 1024 * 1024;
static const char *kJournal = "state.plist";

static BOOL sameNote(const struct stat *a, const struct stat *b) {
    return a->st_dev == b->st_dev && a->st_ino == b->st_ino && a->st_mode == b->st_mode
        && a->st_uid == b->st_uid && a->st_nlink == b->st_nlink && a->st_size == b->st_size
        && a->st_mtimespec.tv_sec == b->st_mtimespec.tv_sec && a->st_mtimespec.tv_nsec == b->st_mtimespec.tv_nsec
        && a->st_ctimespec.tv_sec == b->st_ctimespec.tv_sec && a->st_ctimespec.tv_nsec == b->st_ctimespec.tv_nsec
        && a->st_birthtimespec.tv_sec == b->st_birthtimespec.tv_sec && a->st_birthtimespec.tv_nsec == b->st_birthtimespec.tv_nsec;
}

static BOOL exactKeys(id object, NSArray *keys) {
    return [object isKindOfClass:[NSDictionary class]] && [[NSSet setWithArray:[(NSDictionary *)object allKeys]] isEqual:[NSSet setWithArray:keys]];
}

static BOOL exactValue(id left,id right) {
    NSUInteger a=0,b=0;
    id first=canonicalValue(left,0,&a),second=canonicalValue(right,0,&b);
    return first && second && [first isEqual:second];
}

static BOOL canonicalPath(NSString *path) {
    if (![path isKindOfClass:[NSString class]] || !path.isAbsolutePath) return NO;
    char resolved[PATH_MAX] = {0};
    return realpath(path.fileSystemRepresentation, resolved) && [path isEqualToString:[NSString stringWithUTF8String:resolved]];
}

static NSData *readExactFD(int fd, const struct stat *begin, size_t max) {
    if (!S_ISREG(begin->st_mode) || begin->st_size <= 0 || (uint64_t)begin->st_size > max) return nil;
    NSMutableData *bytes = [NSMutableData dataWithLength:(NSUInteger)begin->st_size];
    size_t off = 0;
    while (off < bytes.length) {
        ssize_t got = pread(fd, (uint8_t *)bytes.mutableBytes + off, bytes.length - off, (off_t)off);
        if (got < 0 && errno == EINTR) continue;
        if (got <= 0) return nil;
        off += (size_t)got;
    }
    struct stat end = {0};
    return fstat(fd, &end) == 0 && sameNote(&end, begin) ? bytes : nil;
}

// Read only the selected, canonical original or owned generated fixture.
// Never retain image bytes in the durable proof or report. Dynamic, animated,
// nonlocal, opaque, aliased or oversized images are deliberately ineligible.
static BOOL staticPNG(NSData *bytes) {
    const uint8_t *p = bytes.bytes;
    static const uint8_t signature[] = {137,80,78,71,13,10,26,10};
    if (bytes.length < 20 || memcmp(p, signature, sizeof(signature))) return NO;
    size_t offset = 8;
    BOOL image = NO;
    while (offset + 12 <= bytes.length) {
        uint32_t length = ((uint32_t)p[offset] << 24) | ((uint32_t)p[offset+1] << 16)
                        | ((uint32_t)p[offset+2] << 8) | p[offset+3];
        if (length > bytes.length - offset - 12) return NO;
        const uint8_t *type = p + offset + 4;
        if (!memcmp(type,"acTL",4) || !memcmp(type,"fcTL",4) || !memcmp(type,"fdAT",4)) return NO;
        if (!memcmp(type,"IDAT",4)) image = YES;
        offset += (size_t)length + 12;
        if (!memcmp(type,"IEND",4)) return length == 0 && image && offset == bytes.length;
    }
    return NO;
}

static NSDictionary *imageProof(NSString *path) {
    if (!canonicalPath(path)) return nil;
    NSString *ext = path.pathExtension.lowercaseString;
    if (![@[@"png", @"jpg", @"jpeg"] containsObject:ext]) return nil;
    int fd = open(path.fileSystemRepresentation, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
    if (fd < 0) return nil;
    struct stat begin = {0}, named = {0};
    NSData *bytes = fstat(fd,&begin)==0 ? readExactFD(fd,&begin,kMaxImage) : nil;
    BOOL unchanged = bytes && lstat(path.fileSystemRepresentation,&named)==0 && sameNote(&begin,&named) && canonicalPath(path);
    close(fd);
    if (!unchanged) return nil;
    CGImageSourceRef image = CGImageSourceCreateWithData((__bridge CFDataRef)bytes,NULL);
    if (!image) return nil;
    CFStringRef rawType = CGImageSourceGetType(image);
    BOOL png = rawType && CFEqual(rawType, CFSTR("public.png"));
    BOOL jpg = rawType && CFEqual(rawType, CFSTR("public.jpeg"));
    BOOL valid = CGImageSourceGetCount(image)==1 && ((png && [ext isEqual:@"png"] && staticPNG(bytes)) || (jpg && ![ext isEqual:@"png"]));
    CFDictionaryRef rawProps = valid ? CGImageSourceCopyPropertiesAtIndex(image,0,NULL) : NULL;
    NSDictionary *props = CFBridgingRelease(rawProps);
    int64_t width = 0, height = 0;
    valid = valid && integer(props[(__bridge NSString *)kCGImagePropertyPixelWidth],&width)
        && integer(props[(__bridge NSString *)kCGImagePropertyPixelHeight],&height)
        && width>0 && width<=16384 && height>0 && height<=16384 && width*height<=67108864;
    // Metadata alone is insufficient rollback evidence for a corrupt image.
    // Decode only a tiny in-memory thumbnail; never output or retain it.
    NSDictionary *thumbOptions=@{(__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways:@YES,
                                 (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize:@64,
                                 (__bridge NSString *)kCGImageSourceShouldCacheImmediately:@YES};
    CGImageRef thumb=valid?CGImageSourceCreateThumbnailAtIndex(image,0,(__bridge CFDictionaryRef)thumbOptions):NULL;
    valid=valid && thumb && CGImageSourceGetStatusAtIndex(image,0)==kCGImageStatusComplete;
    if (thumb) CGImageRelease(thumb);
    CFRelease(image);
    if (!valid) return nil;
    uint8_t hash[CC_SHA256_DIGEST_LENGTH] = {0};
    CC_SHA256(bytes.bytes,(CC_LONG)bytes.length,hash);
    return @{@"path":path,@"device":@(begin.st_dev),@"inode":@(begin.st_ino),@"size":@(begin.st_size),
             @"owner":@(begin.st_uid),@"links":@(begin.st_nlink),
             @"mtime_sec":@(begin.st_mtimespec.tv_sec),@"mtime_ns":@(begin.st_mtimespec.tv_nsec),
             @"ctime_sec":@(begin.st_ctimespec.tv_sec),@"ctime_ns":@(begin.st_ctimespec.tv_nsec),
             @"birth_sec":@(begin.st_birthtimespec.tv_sec),@"birth_ns":@(begin.st_birthtimespec.tv_nsec),
             @"sha256":[NSData dataWithBytes:hash length:sizeof(hash)],@"type":png?@"png":@"jpeg"};
}

// Even a single-frame cached thumbnail of a dynamic wallpaper is not an
// authoritative original. Restrict this trial to ordinary user-selected
// personal file locations; the separate operator must confirm plain static
// selection, not dynamic/shuffle/system or photo-library managed wallpaper.
static BOOL ordinaryPersonalPath(NSString *path,NSString *home) {
    if (![path isKindOfClass:[NSString class]] || ![home isKindOfClass:[NSString class]] || !home.isAbsolutePath) return NO;
    NSString *prefix=[home stringByAppendingString:@"/"];
    if (![path hasPrefix:prefix]) return NO;
    NSArray<NSString *> *parts=[[path substringFromIndex:prefix.length] pathComponents];
    if (parts.count<2 || ![@[@"Desktop",@"Documents",@"Downloads",@"Pictures"] containsObject:parts[0]]) return NO;
    for (NSString *part in parts) if (!part.length || [part hasPrefix:@"."] || [part hasSuffix:@".photoslibrary"] || [part hasSuffix:@".app"]) return NO;
    return YES;
}

static BOOL ownedPersonalOriginal(NSDictionary *proof) {
    int64_t owner=-1,links=0;
    NSString *home=NSHomeDirectory();
    return canonicalPath(home) && ordinaryPersonalPath(proof[@"path"],home)
        && integer(proof[@"owner"],&owner) && owner==(int64_t)getuid()
        && integer(proof[@"links"],&links) && links==1;
}

static NSDictionary *packOptions(NSDictionary *raw) {
    if (!publicOptions(raw)) return nil;
    NSMutableDictionary *packed=[raw mutableCopy];
    NSColor *color=raw[NSWorkspaceDesktopImageFillColorKey];
    if (color) {
        NSData *archive=[NSKeyedArchiver archivedDataWithRootObject:color requiringSecureCoding:YES error:NULL];
        if (!archive || archive.length>kMaxReadbackBytes) return nil;
        packed[NSWorkspaceDesktopImageFillColorKey]=archive;
    }
    return plistRoundtrip(packed)?packed:nil;
}

static NSDictionary *unpackOptions(NSDictionary *packed, NSDictionary *expected) {
    if (![packed isKindOfClass:[NSDictionary class]] || !plistRoundtrip(packed)) return nil;
    NSMutableDictionary *raw=[packed mutableCopy];
    id archive=packed[NSWorkspaceDesktopImageFillColorKey];
    if (archive) {
        if (![archive isKindOfClass:[NSData class]] || [archive length]>kMaxReadbackBytes) return nil;
        NSColor *color=[NSKeyedUnarchiver unarchivedObjectOfClass:[NSColor class] fromData:archive error:NULL];
        if (!color) return nil;
        raw[NSWorkspaceDesktopImageFillColorKey]=color;
    }
    return exactValue(publicOptions(raw),expected)?raw:nil;
}

// Deliberately narrow original proof: product's known plain FillScreen static
// config with explicit black background and equivalent documented public
// scaling/clip/color. No guessed defaults, unknown keys, dynamic options,
// wallpaper collections or unsupported placement. Setter semantics remain
// unproven until exact full A/B/original readbacks are observed.
static BOOL staticConfig(NSDictionary *native, NSDictionary *raw, NSString *path) {
    if (!exactKeys(native,@[@"ImageFilePath",@"Placement",@"BackgroundColor"])
        || ![native[@"ImageFilePath"] isEqual:path] || ![native[@"Placement"] isEqual:@"FillScreen"]
        || !exactKeys(raw,@[NSWorkspaceDesktopImageScalingKey,NSWorkspaceDesktopImageAllowClippingKey,NSWorkspaceDesktopImageFillColorKey])) return NO;
    NSArray *black=native[@"BackgroundColor"];
    if (![black isKindOfClass:[NSArray class]] || black.count!=3) return NO;
    for (id component in black) {
        int64_t n=-1;
        if (!integer(component,&n) || n!=0) return NO;
    }
    int64_t scaling=-1; BOOL clipping=NO;
    if (!integer(raw[NSWorkspaceDesktopImageScalingKey],&scaling) || scaling!=NSImageScaleProportionallyUpOrDown
        || !boolean(raw[NSWorkspaceDesktopImageAllowClippingKey],&clipping) || !clipping || !publicOptions(raw)) return NO;
    NSColor *color=[(NSColor *)raw[NSWorkspaceDesktopImageFillColorKey] colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    return color && fabs(color.redComponent)<1e-8 && fabs(color.greenComponent)<1e-8
        && fabs(color.blueComponent)<1e-8 && fabs(color.alphaComponent-1)<1e-8;
}

static NSURL *exactURL(NSString *urlString, NSString *path) {
    if (![urlString isKindOfClass:[NSString class]]) return nil;
    NSURL *url=[NSURL URLWithString:urlString];
    if (!url.isFileURL || ![url.path isEqual:path] || ![url.absoluteString isEqual:urlString]
        || url.query || url.fragment || url.user || url.password || (url.host.length && ![url.host isEqual:@"localhost"])) return nil;
    return url;
}

// Include exact normalized readback, original URL and bounded no-follow
// hash. Unknown wallpaper paths are never opened for content after prepare.
static NSDictionary *observe(ReadApis apis,pid_t pid,NSDictionary *expected,NSArray *allowed,NSString *waitingTarget,NSString **reason) {
    NSScreen *screen=nil;
    NSDictionary *before=authority(apis,pid,&screen,reason);
    if (!before || (expected && !exactValue(before,expected))) { *reason=@"identity-unverified"; return nil; }
    NSDictionary *read=readbacks(apis,before,screen,reason);
    NSWorkspace *workspace=NSWorkspace.sharedWorkspace;
    NSURL *url=read?[workspace desktopImageURLForScreen:screen]:nil;
    NSDictionary *raw=read?[workspace desktopImageOptionsForScreen:screen]:nil;
    NSScreen *again=nil;
    NSDictionary *after=authority(apis,pid,&again,reason);
    if (!after || !exactValue(before,after)) { *reason=@"identity-unverified"; return nil; }
    if (!read) { *reason=@"readback-unavailable"; return nil; }
    NSString *path=read[@"path"][@"path"];
    if (allowed && ![allowed containsObject:path]) { *reason=@"unexpected-wallpaper"; return nil; }
    if (!expected && !allowed && !ordinaryPersonalPath(path,NSHomeDirectory())) { *reason=@"original-location-unverified"; return nil; }
    // While an asynchronous setter settles, do not repeatedly hash the
    // previous image; only the positively observed desired target is opened.
    if (waitingTarget && ![path isEqual:waitingTarget]) return @{@"authority":before,@"waiting":@YES};
    if (!exactURL(url.absoluteString,path) || ![read[@"native"][@"ImageFilePath"] isEqual:path]
        || !exactValue(publicOptions(raw),read[@"public"])) { *reason=@"readback-unavailable"; return nil; }
    NSDictionary *packed=packOptions(raw);
    NSDictionary *proof=imageProof(path);
    NSDictionary *finalIdentity=authority(apis,pid,&again,reason);
    if (!finalIdentity || !exactValue(before,finalIdentity)) { *reason=@"identity-unverified"; return nil; }
    if (!proof || !packed || ![pathIdentity(path) isEqual:read[@"path"]]) { *reason=@"source-unverified"; return nil; }
    NSDictionary *snap=@{@"readback":read,@"url":url.absoluteString,@"source":proof};
    return @{@"authority":before,@"snapshot":snap,@"options":packed};
}

static NSString *snapshotPath(NSDictionary *snap) { return snap[@"source"][@"path"]; }

static NSDictionary *stable(ReadApis apis,pid_t pid,NSDictionary *expected,NSArray *allowed,NSString **reason) {
    NSDictionary *first=nil;
    for (unsigned i=0;i<3;i++) {
        NSDictionary *row=observe(apis,pid,expected,allowed,nil,reason);
        if (!row) return nil;
        if (first && (!exactValue(row[@"authority"],first[@"authority"]) || !exactValue(row[@"snapshot"],first[@"snapshot"]))) {
            *reason=@"readback-changed"; return nil;
        }
        first=row; expected=first[@"authority"]; allowed=@[snapshotPath(first[@"snapshot"])];
        if (i<2) usleep(125000);
    }
    return first;
}

static NSDictionary *settle(ReadApis apis,pid_t pid,NSDictionary *identity,NSString *previous,NSString *target,NSString **reason) {
    NSDictionary *last=nil; unsigned matches=0;
    for (unsigned i=0;i<24;i++) {
        NSDictionary *row=observe(apis,pid,identity,@[previous,target],target,reason);
        if (!row) {
            if (![*reason isEqual:@"readback-unavailable"]) return nil;
            last=nil; matches=0;
        } else if ([snapshotPath(row[@"snapshot"]) isEqual:target]) {
            matches=(last && exactValue(row[@"snapshot"],last[@"snapshot"]))?matches+1:1;
            last=row;
            if (matches>=3) return row;
        } else { last=nil; matches=0; }
        if (i<23) usleep(250000);
    }
    *reason=@"target-not-confirmed"; return nil;
}

static NSDictionary *rootIdentity(int fd,NSString *root) {
    struct stat held={0},named={0};
    if (fstat(fd,&held)!=0 || lstat(root.fileSystemRepresentation,&named)!=0 || !canonicalPath(root)
        || !S_ISDIR(held.st_mode) || held.st_uid!=getuid() || (held.st_mode&0777)!=0700
        || held.st_dev!=named.st_dev || held.st_ino!=named.st_ino || held.st_mode!=named.st_mode) return nil;
    return @{@"dev":@(held.st_dev),@"ino":@(held.st_ino)};
}

static int openRoot(NSString *root) {
    NSString *base=[NSHomeDirectory() stringByAppendingPathComponent:@".cache"];
    NSString *name=root.lastPathComponent;
    NSString *prefix=@"lw-default-space-trial.";
    if (![[root stringByDeletingLastPathComponent] isEqual:base] || !canonicalPath(base)
        || ![name hasPrefix:prefix] || name.length!=prefix.length+32) return -1;
    for (NSUInteger i=prefix.length;i<name.length;i++) {
        unichar c=[name characterAtIndex:i];
        if (!((c>='0'&&c<='9')||(c>='a'&&c<='f'))) return -1;
    }
    struct stat parent={0};
    if (lstat(base.fileSystemRepresentation,&parent)!=0 || !S_ISDIR(parent.st_mode) || parent.st_uid!=getuid() || (parent.st_mode&0022)) return -1;
    int fd=open(root.fileSystemRepresentation,O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC);
    if (fd<0) return -1;
    if (!rootIdentity(fd,root)) { close(fd); return -1; }
    return fd;
}

static BOOL journalNote(const struct stat *note) {
    return S_ISREG(note->st_mode) && note->st_uid==getuid() && note->st_nlink==1 && (note->st_mode&0777)==0600;
}

static NSDictionary *readJournal(int root,struct stat *version) {
    int fd=openat(root,kJournal,O_RDONLY|O_NOFOLLOW|O_CLOEXEC|O_NONBLOCK);
    if (fd<0) return nil;
    struct stat named={0};
    NSData *bytes=fstat(fd,version)==0 && journalNote(version)?readExactFD(fd,version,kMaxJournal):nil;
    BOOL same=bytes && fstatat(root,kJournal,&named,AT_SYMLINK_NOFOLLOW)==0 && sameNote(version,&named);
    close(fd);
    if (!same) return nil;
    id value=[NSPropertyListSerialization propertyListWithData:bytes options:NSPropertyListImmutable format:NULL error:NULL];
    return [value isKindOfClass:[NSDictionary class]]?value:nil;
}

static BOOL writeAllFD(int fd,NSData *bytes) {
    size_t off=0;
    while (off<bytes.length) {
        ssize_t count=write(fd,(const uint8_t *)bytes.bytes+off,bytes.length-off);
        if (count<0 && errno==EINTR) continue;
        if (count<=0) return NO;
        off+=(size_t)count;
    }
    return YES;
}

// Never mutate a non-owned file: only an exclusive temp and the exact fixed
// journal under the verified owner-only root. File + parent sync are required
// before any setter. Failure retains proof and forbids a new setter.
static BOOL saveJournal(int root,NSString *path,NSDictionary *state,struct stat *version,BOOL exists) {
    if (![rootIdentity(root,path) isEqual:state[@"root"]]) return NO;
    NSData *bytes=[NSPropertyListSerialization dataWithPropertyList:state format:NSPropertyListBinaryFormat_v1_0 options:0 error:NULL];
    if (!bytes || bytes.length==0 || bytes.length>kMaxJournal) return NO;
    struct stat named={0};
    int result=fstatat(root,kJournal,&named,AT_SYMLINK_NOFOLLOW);
    if (exists ? result!=0 || !journalNote(&named) || !sameNote(version,&named) : result==0 || errno!=ENOENT) return NO;
    char name[64]={0};
    snprintf(name,sizeof(name),"state.%08x%08x.next",arc4random(),arc4random());
    int fd=openat(root,name,O_WRONLY|O_CREAT|O_EXCL|O_NOFOLLOW|O_CLOEXEC,0600);
    if (fd<0) return NO;
    struct stat staged={0},current={0};
    BOOL ok=writeAllFD(fd,bytes) && fsync(fd)==0 && fstat(fd,&staged)==0 && journalNote(&staged);
    close(fd);
    result=fstatat(root,kJournal,&named,AT_SYMLINK_NOFOLLOW);
    int nameError=errno;
    ok=ok && [rootIdentity(root,path) isEqual:state[@"root"]]
        && fstatat(root,name,&current,AT_SYMLINK_NOFOLLOW)==0 && sameNote(&staged,&current)
        && (exists ? result==0 && sameNote(version,&named) : result!=0 && nameError==ENOENT);
    if (!ok) { if (fstatat(root,name,&current,AT_SYMLINK_NOFOLLOW)==0 && sameNote(&staged,&current)) unlinkat(root,name,0); return NO; }
    // Initial publication is exclusive; later replacement is limited to the
    // exact journal version verified above (same-UID TOCTOU not a sandbox).
    result=exists?renameat(root,name,root,kJournal):renameatx_np(root,name,root,kJournal,RENAME_EXCL);
    if (result!=0) { if (fstatat(root,name,&current,AT_SYMLINK_NOFOLLOW)==0 && sameNote(&staged,&current)) unlinkat(root,name,0); return NO; }
    return fsync(root)==0 && fstatat(root,kJournal,version,AT_SYMLINK_NOFOLLOW)==0 && journalNote(version)
        && version->st_dev==staged.st_dev && version->st_ino==staged.st_ino;
}

// Narrow alternate baseline authority: not a generic static-image policy.
// This fixed personal file was actually chosen by a separately authorized
// public one-shot. Its validated private receipt remains required throughout
// the trial and recovery. No opaque former original is used or inferred.
static NSString *knownStaticPath(void) { return [NSHomeDirectory() stringByAppendingPathComponent:@"Pictures/LiveWall-static-wallpaper.png"]; }
static NSData *shaData(NSData *bytes) {
    if (![bytes isKindOfClass:[NSData class]] || bytes.length==0 || bytes.length>64*1024*1024) return nil;
    uint8_t hash[CC_SHA256_DIGEST_LENGTH]={0};CC_SHA256(bytes.bytes,(CC_LONG)bytes.length,hash);
    return [NSData dataWithBytes:hash length:sizeof(hash)];
}
static NSString *hexHash(NSData *hash) {
    if (![hash isKindOfClass:[NSData class]] || hash.length!=CC_SHA256_DIGEST_LENGTH)return nil;
    const uint8_t *bytes=hash.bytes;char hex[65]={0};
    for (size_t i=0;i<32;i++) snprintf(hex+i*2,3,"%02x",bytes[i]);
    return [NSString stringWithUTF8String:hex];
}
static BOOL receiptToken(NSString *token) {
    if (![token isKindOfClass:[NSString class]] || token.length!=8)return NO;
    for (NSUInteger i=0;i<token.length;i++) {
        unichar c=[token characterAtIndex:i];
        if (!((c>='0'&&c<='9')||(c>='a'&&c<='z')||(c>='A'&&c<='Z')))return NO;
    }
    return YES;
}
static NSData *receiptLeaf(int fd,const char *name,size_t max,BOOL binary) {
    int leaf=openat(fd,name,O_RDONLY|O_NOFOLLOW|O_CLOEXEC|O_NONBLOCK);
    if (leaf<0)return nil;
    struct stat note={0},current={0};
    BOOL safe=fstat(leaf,&note)==0 && S_ISREG(note.st_mode) && note.st_uid==getuid() && note.st_nlink==1
        && (binary ? (note.st_mode&0777)==0700 : (note.st_mode&0777)==0600);
    NSData *bytes=safe?readExactFD(leaf,&note,max):nil;
    if (!bytes || fstatat(fd,name,&current,AT_SYMLINK_NOFOLLOW)!=0 || !sameNote(&note,&current))bytes=nil;
    close(leaf);return bytes;
}
static NSDictionary *decodeReceipt(NSData *bytes) {
    if (!bytes)return nil;
    id value=[NSPropertyListSerialization propertyListWithData:bytes options:NSPropertyListImmutable format:NULL error:NULL];
    return [value isKindOfClass:[NSDictionary class]] && plistRoundtrip(value)?value:nil;
}
static BOOL receiptRecords(NSDictionary *pending,NSDictionary *confirmed,NSData *chosenHash,NSString *path) {
    if (!exactKeys(pending,@[@"v",@"phase",@"authority",@"chosen",@"url",@"public"])
        || !exactKeys(confirmed,@[@"v",@"phase",@"authority",@"chosen",@"actual",@"options_equal",@"trial_shape_eligible",@"setter_returned"]))return NO;
    int64_t pv=0,cv=0;BOOL returned=NO,options=NO,shape=NO;
    if (!integer(pending[@"v"],&pv)||pv!=1||!integer(confirmed[@"v"],&cv)||cv!=1||![pending[@"phase"] isEqual:@"pending"]||![confirmed[@"phase"] isEqual:@"confirmed"]
        ||!boolean(confirmed[@"setter_returned"],&returned)||!returned||!boolean(confirmed[@"options_equal"],&options)||!boolean(confirmed[@"trial_shape_eligible"],&shape)
        ||!exactValue(pending[@"authority"],confirmed[@"authority"])||!exactValue(pending[@"chosen"],confirmed[@"chosen"]))return NO;
    NSDictionary *chosen=confirmed[@"chosen"],*actual=confirmed[@"actual"];
    if (!exactKeys(chosen,@[@"path",@"sha256",@"device",@"inode",@"size",@"mtime_s",@"mtime_ns",@"ctime_s",@"ctime_ns"])
        || ![chosen[@"path"] isEqual:path] || ![chosen[@"sha256"] isEqual:hexHash(chosenHash)] || !exactKeys(actual,@[@"readback",@"url"]))return NO;
    NSDictionary *read=actual[@"readback"];
    if (!exactKeys(read,@[@"native",@"public",@"path"]) || ![read[@"native"] isKindOfClass:[NSDictionary class]]
        || ![read[@"native"][@"ImageFilePath"] isEqual:path] || ![read[@"path"] isKindOfClass:[NSDictionary class]] || ![read[@"path"][@"path"] isEqual:path]
        || ![actual[@"url"] isEqual:pending[@"url"]] || !exactURL(actual[@"url"],path)
        || !exactKeys(read[@"public"],@[NSWorkspaceDesktopImageScalingKey,NSWorkspaceDesktopImageAllowClippingKey,NSWorkspaceDesktopImageFillColorKey]))return NO;
    // These are the documented *actual* public options, not the requested
    // (possibly normalized) options. Unknown native fields are preserved as
    // exact opaque data; their semantics are never guessed.
    NSDictionary *pathFields=@{@"device":@"device",@"inode":@"inode",@"size":@"length",@"mtime_s":@"modified_seconds",@"mtime_ns":@"modified_nanos"};
    for (NSString *key in pathFields)if(!exactValue(chosen[key],read[@"path"][pathFields[key]]))return NO;
    int64_t scaling=-1;BOOL clipping=NO;
    return integer(read[@"public"][NSWorkspaceDesktopImageScalingKey],&scaling)&&scaling>=0&&scaling<=3
        &&boolean(read[@"public"][NSWorkspaceDesktopImageAllowClippingKey],&clipping)
        &&exactKeys(read[@"public"][NSWorkspaceDesktopImageFillColorKey],@[@"color_profile",@"components",@"color_model"])
        &&plistRoundtrip(read[@"native"])!=nil && plistRoundtrip(read[@"public"])!=nil;
}
static NSDictionary *loadKnownReceipt(NSString *token,NSData *expectedManifest) {
    if (!receiptToken(token))return nil;
    NSString *root=[@"/private/tmp/lw-static-replacement." stringByAppendingString:token];
    int fd=open(root.fileSystemRepresentation,O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC);
    if (fd<0)return nil;
    NSDictionary *owned=rootIdentity(fd,root);
    NSData *manifestBytes=owned?receiptLeaf(fd,"validated.plist",kMaxReadbackBytes,NO):nil;
    NSData *manifestHash=shaData(manifestBytes);NSDictionary *manifest=decodeReceipt(manifestBytes);
    if (!manifest || (expectedManifest&&![manifestHash isEqual:expectedManifest])
        || !exactKeys(manifest,@[@"v",@"root",@"pending_sha256",@"confirmed_sha256",@"replace_sha256",@"chosen_sha256"])
        || !exactValue(manifest[@"root"],owned)) {close(fd);return nil;}
    int64_t v=0;if(!integer(manifest[@"v"],&v)||v!=1){close(fd);return nil;}
    NSData *pending=receiptLeaf(fd,"pending.plist",kMaxReadbackBytes,NO),*confirmed=receiptLeaf(fd,"confirmed.plist",kMaxReadbackBytes,NO),*binary=receiptLeaf(fd,"replace",16*1024*1024,YES);
    BOOL matches=[shaData(pending) isEqual:manifest[@"pending_sha256"]]&&[shaData(confirmed) isEqual:manifest[@"confirmed_sha256"]]
        &&[shaData(binary) isEqual:manifest[@"replace_sha256"]]&&[rootIdentity(fd,root) isEqual:owned];close(fd);
    NSDictionary *p=decodeReceipt(pending),*c=decodeReceipt(confirmed);
    if (!matches||!receiptRecords(p,c,manifest[@"chosen_sha256"],knownStaticPath()))return nil;
    return @{@"authority":c[@"authority"],@"chosen":c[@"chosen"],@"actual":c[@"actual"],@"qualifier":@{@"token":token,@"manifest_sha256":manifestHash}};
}
static BOOL receiptSourceMatches(NSDictionary *chosen,NSDictionary *actual) {
    if (![chosen[@"path"] isEqual:actual[@"path"]] || ![chosen[@"sha256"] isEqual:hexHash(actual[@"sha256"])] || ![actual[@"type"] isEqual:@"png"])return NO;
    NSDictionary *fields=@{@"device":@"device",@"inode":@"inode",@"size":@"size",@"mtime_s":@"mtime_sec",@"mtime_ns":@"mtime_ns",@"ctime_s":@"ctime_sec",@"ctime_ns":@"ctime_ns"};
    for (NSString *key in fields)if(!exactValue(chosen[key],actual[fields[key]]))return NO;
    return YES;
}
static BOOL receiptObservationMatches(NSDictionary *receipt,NSDictionary *authorityValue,NSDictionary *snapshot) {
    return receipt && snapshot && exactValue(receipt[@"authority"],authorityValue)
        && exactValue(receipt[@"actual"][@"readback"],snapshot[@"readback"])
        && [receipt[@"actual"][@"url"] isEqual:snapshot[@"url"]]
        && receiptSourceMatches(receipt[@"chosen"],snapshot[@"source"]);
}
static BOOL knownMode(NSDictionary *state) { int64_t v=0;return integer(state[@"v"],&v)&&v==2; }

static NSString *phaseLabel(NSString *phase) {
    if ([@[@"pending-a",@"confirmed-a",@"recovery-only-a"] containsObject:phase]) return @"a";
    if ([@[@"pending-b",@"confirmed-b",@"recovery-only-b"] containsObject:phase]) return @"b";
    if ([@[@"pending-original",@"prepared",@"restored",@"restored-incomplete"] containsObject:phase]) return @"original";
    return nil;
}

static BOOL phaseValid(NSString *phase,int64_t generation,BOOL complete) {
    if ([phase isEqual:@"prepared"]) return generation==0 && complete;
    if ([@[@"pending-a",@"confirmed-a"] containsObject:phase]) return generation==1 && complete;
    if ([phase isEqual:@"recovery-only-a"]) return generation==1 && !complete;
    if ([@[@"pending-b",@"confirmed-b"] containsObject:phase]) return generation==2 && complete;
    if ([phase isEqual:@"recovery-only-b"]) return generation==2 && !complete;
    if ([@[@"pending-original",@"restored",@"restored-incomplete"] containsObject:phase]) return (generation==3 || (generation==2 && !complete))
        && (![phase isEqual:@"restored"] || (complete && generation==3)) && (![phase isEqual:@"restored-incomplete"] || !complete);
    return NO;
}

static NSString *stepTarget(NSString *phase,NSString *step) {
    if ([step isEqual:@"--apply-a"] && [phase isEqual:@"prepared"]) return @"a";
    if ([step isEqual:@"--apply-b"] && [phase isEqual:@"confirmed-a"]) return @"b";
    if ([step isEqual:@"--restore"] && [@[@"confirmed-a",@"confirmed-b",@"recovery-only-a",@"recovery-only-b"] containsObject:phase]) return @"original";
    return nil;
}

static NSDictionary *targetProof(NSDictionary *state,NSString *label) {
    return [label isEqual:@"original"]?state[@"original"][@"source"]:state[label];
}

static NSDictionary *expectedTarget(NSDictionary *state,NSString *label) {
    if ([label isEqual:@"original"]) return state[@"original"];
    // Construct only the same supported plain placement/options at a new
    // generated image path. Actual target metadata/readback must match.
    NSDictionary *proof=state[label]; NSString *path=proof[@"path"];
    if (knownMode(state))return @{@"url":[NSURL fileURLWithPath:path].absoluteString,@"source":proof};
    NSMutableDictionary *native=[state[@"original"][@"readback"][@"native"] mutableCopy];
    NSDictionary *note=pathIdentity(path);
    if (!note) return nil;
    native[@"ImageFilePath"]=path;
    return @{@"readback":@{@"native":native,@"public":state[@"original"][@"readback"][@"public"],@"path":note},
             @"url":[NSURL fileURLWithPath:path].absoluteString,@"source":proof};
}

static BOOL stateShape(NSDictionary *state,NSDictionary *root,NSString *rootPath) {
    NSArray *keys=@[@"v",@"root",@"authority",@"original",@"options",@"a",@"b",@"phase",@"generation",@"last",@"complete"];
    BOOL known=knownMode(state);
    if (known)keys=[keys arrayByAddingObject:@"receipt"];
    if (!exactKeys(state,keys) || ![state[@"root"] isEqual:root]) return NO;
    int64_t v=0,gen=-1; BOOL complete=NO;
    if (!integer(state[@"v"],&v)||(v!=1&&v!=2)||!integer(state[@"generation"],&gen)||!boolean(state[@"complete"],&complete)
        || ![state[@"phase"] isKindOfClass:[NSString class]] || !phaseValid(state[@"phase"],gen,complete)
        || ![state[@"authority"] isKindOfClass:[NSDictionary class]] || ![state[@"original"] isKindOfClass:[NSDictionary class]]
        || ![state[@"last"] isKindOfClass:[NSDictionary class]] || ![state[@"a"] isKindOfClass:[NSDictionary class]]|| ![state[@"b"] isKindOfClass:[NSDictionary class]]) return NO;
    NSDictionary *orig=state[@"original"];
    if (!exactKeys(orig,@[@"readback",@"url",@"source"]) || ![orig[@"source"] isKindOfClass:[NSDictionary class]]
        || ![orig[@"readback"] isKindOfClass:[NSDictionary class]]) return NO;
    NSString *p=snapshotPath(orig);
    if (![p isKindOfClass:[NSString class]] || !exactURL(orig[@"url"],p)
        || [p hasPrefix:[rootPath stringByAppendingString:@"/"]]
        || ![state[@"a"][@"path"] isEqual:[rootPath stringByAppendingPathComponent:@"a.png"]]
        || ![state[@"b"][@"path"] isEqual:[rootPath stringByAppendingPathComponent:@"b.png"]]) return NO;
    NSDictionary *options=unpackOptions(state[@"options"],orig[@"readback"][@"public"]);
    if (!options || !ownedPersonalOriginal(orig[@"source"]))return NO;
    if (known) {
        NSDictionary *qualifier=state[@"receipt"];
        if (!exactKeys(qualifier,@[@"token",@"manifest_sha256"])||![qualifier[@"manifest_sha256"] isKindOfClass:[NSData class]]||[qualifier[@"manifest_sha256"] length]!=32)return NO;
        NSDictionary *receipt=loadKnownReceipt(qualifier[@"token"],qualifier[@"manifest_sha256"]);
        if (!receiptObservationMatches(receipt,state[@"authority"],orig))return NO;
    } else if (!staticConfig(orig[@"readback"][@"native"],options,p))return NO;
    NSString *phase=state[@"phase"],*last=snapshotPath(state[@"last"]),*label=phaseLabel(phase);
    if ([phase isEqual:@"pending-a"]) label=@"original";
    if ([phase isEqual:@"pending-b"]) label=@"a";
    if ([phase isEqual:@"pending-original"]) label=gen==2?@"a":@"b";
    return [last isEqual:targetProof(state,label)[@"path"]] && [state[@"last"][@"source"] isEqual:targetProof(state,label)];
}

static int report(NSString *status,NSString *phase,NSString *reason) {
    return emit(@{@"status":status,@"phase":phase?:@"unknown",@"reason":reason?:@"none",
                  @"setter_semantics":[@[@"none",@"prepared"] containsObject:phase]?@"untested":@"single-screen-trial"},[status isEqual:@"ok"]?0:2);
}

static int prepare(ReadApis apis,pid_t pid,int fd,NSString *root,BOOL inspect,NSString *token) {
    NSString *reason=nil;
    NSDictionary *receipt=token?loadKnownReceipt(token,nil):nil;
    if (token&&!receipt)return report(@"blocked",@"none",@"known-receipt-unverified");
    NSDictionary *observed=stable(apis,pid,receipt[@"authority"],token?@[knownStaticPath()]:nil,&reason);
    if (!observed) return report(@"blocked",@"none",reason);
    NSDictionary *orig=observed[@"snapshot"];
    NSDictionary *raw=unpackOptions(observed[@"options"],orig[@"readback"][@"public"]);
    if (!ownedPersonalOriginal(orig[@"source"])) return report(@"blocked",@"none",@"original-location-unverified");
    if (!raw)return report(@"blocked",@"none",@"original-not-representable");
    if (token) {
        if (!receiptObservationMatches(receipt,observed[@"authority"],orig))return report(@"blocked",@"none",@"known-receipt-mismatch");
    } else if (!staticConfig(orig[@"readback"][@"native"],raw,snapshotPath(orig))) return report(@"blocked",@"none",@"original-not-representable");
    if (inspect) return report(@"ok",@"none",@"none");
    NSDictionary *a=imageProof([root stringByAppendingPathComponent:@"a.png"]),*b=imageProof([root stringByAppendingPathComponent:@"b.png"]);
    if (!a || !b || [a[@"sha256"] isEqual:b[@"sha256"]] || [snapshotPath(orig) hasPrefix:[root stringByAppendingString:@"/"]]) return report(@"blocked",@"none",@"fixture-unverified");
    NSDictionary *owned=rootIdentity(fd,root);
    if (!owned) return report(@"blocked",@"none",@"root-unverified");
    NSMutableDictionary *state=[@{@"v":token?@2:@1,@"root":owned,@"authority":observed[@"authority"],@"original":orig,@"options":observed[@"options"],
                          @"a":a,@"b":b,@"phase":@"prepared",@"generation":@0,@"last":orig,@"complete":@YES} mutableCopy];
    if (token)state[@"receipt"]=receipt[@"qualifier"];
    struct stat version={0};
    if (!stateShape(state,owned,root) || !saveJournal(fd,root,state,&version,NO)) return report(@"blocked",@"unknown",@"journal-unverified");
    return report(@"ok",@"prepared",@"none");
}

static BOOL allSources(NSDictionary *state) {
    for (NSString *label in @[@"original",@"a",@"b"]) {
        NSDictionary *proof=targetProof(state,label);
        if (![imageProof(proof[@"path"]) isEqual:proof]) return NO;
    }
    return YES;
}

// Only this call may mutate wallpaper. The caller has persisted one pending
// intent, verified the same physical/session/Space epoch, current exact
// previous readback, all content proofs and the captured original options.
static BOOL invokePublicSetter(NSURL *url,NSScreen *screen,NSDictionary *options) {
    NSError *error=nil;
    return [NSWorkspace.sharedWorkspace setDesktopImageURL:url forScreen:screen options:options error:&error];
}

static int applyStep(ReadApis apis,pid_t pid,int fd,NSString *root,NSMutableDictionary *state,struct stat *version,NSString *step) {
    NSString *phase=state[@"phase"],*label=stepTarget(phase,step),*reason=nil;
    if (!label) return report(@"blocked",phase,@"step-refused");
    NSDictionary *identity=state[@"authority"],*last=state[@"last"],*original=state[@"original"],*proof=targetProof(state,label);
    NSDictionary *now=stable(apis,pid,identity,@[snapshotPath(last)],&reason);
    if (!now || !exactValue(now[@"snapshot"],last) || !allSources(state)) return report(@"blocked",phase,reason?:@"source-unverified");
    NSDictionary *options=unpackOptions(state[@"options"],original[@"readback"][@"public"]);
    NSDictionary *target=expectedTarget(state,label);
    NSURL *url=exactURL(target[@"url"],proof[@"path"]);
    if (!options || !url || !target) return report(@"blocked",phase,@"target-unverified");
    NSString *pending=[@"pending-" stringByAppendingString:label];
    state[@"phase"]=pending; state[@"generation"]=@([state[@"generation"] longLongValue]+1);
    if ([label isEqual:@"original"] && ![phase isEqual:@"confirmed-b"]) state[@"complete"]=@NO;
    if (!saveJournal(fd,root,state,version,YES)) return report(@"blocked",@"unknown",@"journal-unverified");
    struct stat settledVersion={0};
    NSDictionary *durable=readJournal(fd,&settledVersion);
    if (!exactValue(durable,state) || !sameNote(version,&settledVersion) || !allSources(state)
        || !stateShape(state,rootIdentity(fd,root),root)) return report(@"blocked",pending,@"pre-setter-guard-changed");
    now=observe(apis,pid,identity,@[snapshotPath(last)],nil,&reason);
    NSScreen *screen=nil;
    NSDictionary *current=authority(apis,pid,&screen,&reason);
    if (!now || !exactValue(now[@"snapshot"],last) || !exactValue(current,identity)
        || NSProcessInfo.processInfo.thermalState!=NSProcessInfoThermalStateNominal) return report(@"blocked",pending,@"pre-setter-guard-changed");
    BOOL invoked=invokePublicSetter(url,screen,options);
    NSDictionary *seen=settle(apis,pid,identity,snapshotPath(last),proof[@"path"],&reason);
    NSDictionary *actual=seen[@"snapshot"];
    if (!actual || !exactValue(actual[@"source"],proof) || !allSources(state)) return report(@"blocked",pending,reason?:@"target-not-confirmed");
    if ([label isEqual:@"original"]) {
        if (!exactValue(actual,original)) return report(@"blocked",pending,@"original-not-restored");
        BOOL complete=invoked && [state[@"complete"] boolValue];
        state[@"complete"]=@(complete); state[@"phase"]=complete?@"restored":@"restored-incomplete";
    } else {
        // The narrow receipt-qualified mode does not predict undocumented
        // private native fields for new A/B paths. Record every actual field
        // as the next exact full readback, require documented public options
        // and exact chosen test source/URL; final original equality remains
        // strict and includes all native fields. Ordinary mode is unchanged.
        BOOL match=knownMode(state)?([actual[@"url"] isEqual:target[@"url"]]
            && exactValue(actual[@"readback"][@"public"],original[@"readback"][@"public"])):exactValue(actual,target);
        BOOL complete=invoked && match;
        state[@"complete"]=@(complete);
        state[@"phase"]=[(complete?@"confirmed-":@"recovery-only-") stringByAppendingString:label];
    }
    state[@"last"]=actual;
    if (!saveJournal(fd,root,state,version,YES)) return report(@"blocked",pending,@"journal-unverified");
    return report(@"ok",state[@"phase"],[state[@"complete"] boolValue]?@"none":([state[@"phase"] isEqual:@"restored-incomplete"]?@"trial-incomplete":@"restoration-required"));
}

// Explicit recovery is not auto retry. Only a stable, exact latest pending
// target may become recovery-only (or exact original settle). An unknown,
// different, disconnected, or changed scope is never overwritten.
static int reconcile(ReadApis apis,pid_t pid,int fd,NSString *root,NSMutableDictionary *state,struct stat *version) {
    NSString *phase=state[@"phase"],*label=phaseLabel(phase),*reason=nil;
    if (![phase hasPrefix:@"pending-"]) {
        NSDictionary *known=stable(apis,pid,state[@"authority"],@[snapshotPath(state[@"last"])],&reason);
        if (!known || !exactValue(known[@"snapshot"],state[@"last"]) || !allSources(state)) return report(@"blocked",phase,reason?:@"source-unverified");
        if ([phase isEqual:@"restored-incomplete"]) return report(@"ok",phase,@"trial-incomplete");
        return report(@"ok",phase,@"none");
    }
    NSDictionary *proof=targetProof(state,label);
    NSDictionary *observed=stable(apis,pid,state[@"authority"],@[proof[@"path"]],&reason);
    NSDictionary *actual=observed[@"snapshot"];
    if (!actual || !exactValue(actual[@"source"],proof) || !allSources(state)) return report(@"blocked",phase,reason?:@"target-not-confirmed");
    if ([label isEqual:@"original"] && !exactValue(actual,state[@"original"])) return report(@"blocked",phase,@"original-not-restored");
    state[@"phase"]=[label isEqual:@"original"]?@"restored-incomplete":[@"recovery-only-" stringByAppendingString:label];
    state[@"complete"]=@NO; state[@"last"]=actual;
    if (!saveJournal(fd,root,state,version,YES)) return report(@"blocked",phase,@"journal-unverified");
    return report(@"ok",state[@"phase"],[state[@"phase"] isEqual:@"restored-incomplete"]?@"trial-incomplete":@"restoration-required");
}

static int trialFixtures(void) {
    NSDictionary *native=@{@"ImageFilePath":@"/fixture/image.png",@"Placement":@"FillScreen",@"BackgroundColor":@[@0,@0,@0]};
    NSDictionary *raw=@{NSWorkspaceDesktopImageScalingKey:@(NSImageScaleProportionallyUpOrDown),NSWorkspaceDesktopImageAllowClippingKey:@YES,
                        NSWorkspaceDesktopImageFillColorKey:[NSColor colorWithSRGBRed:0 green:0 blue:0 alpha:1]};
    NSDictionary *packed=packOptions(raw),*decoded=unpackOptions(packed,publicOptions(raw));
    if (!decoded || !staticConfig(native,decoded,@"/fixture/image.png") || staticConfig(native,raw,@"/different.png")) return 1;
    NSMutableDictionary *bad=[native mutableCopy]; bad[@"DynamicMode"]=@YES;
    if (staticConfig(bad,raw,@"/fixture/image.png")) return 1;
    bad=[native mutableCopy];bad[@"Placement"]=@"Tile";
    if (staticConfig(bad,raw,@"/fixture/image.png")) return 1;
    bad=[native mutableCopy];bad[@"BackgroundColor"]=@[@0,@1,@0];
    if (staticConfig(bad,raw,@"/fixture/image.png")) return 1;
    NSMutableDictionary *badOpts=[raw mutableCopy];[badOpts removeObjectForKey:NSWorkspaceDesktopImageFillColorKey];
    if (staticConfig(native,badOpts,@"/fixture/image.png")) return 1;
    badOpts=[raw mutableCopy];badOpts[NSWorkspaceDesktopImageAllowClippingKey]=@NO;
    if (staticConfig(native,badOpts,@"/fixture/image.png")) return 1;
    if (!phaseValid(@"prepared",0,YES) || phaseValid(@"prepared",1,YES) || !phaseValid(@"pending-a",1,YES)
        || phaseValid(@"recovery-only-a",1,YES) || !phaseValid(@"recovery-only-a",1,NO)
        || !phaseValid(@"pending-original",2,NO) || phaseValid(@"restored",2,YES) || !phaseValid(@"restored",3,YES)
        || !phaseValid(@"restored-incomplete",2,NO) || phaseValid(@"unknown",0,YES)) return 1;
    if (![stepTarget(@"prepared",@"--apply-a") isEqual:@"a"] || ![stepTarget(@"confirmed-a",@"--apply-b") isEqual:@"b"]
        || ![stepTarget(@"recovery-only-a",@"--restore") isEqual:@"original"] || stepTarget(@"recovery-only-a",@"--apply-b")
        || stepTarget(@"pending-a",@"--apply-b") || stepTarget(@"pending-b",@"--restore") || stepTarget(@"restored",@"--apply-a")) return 1;
    if (!ordinaryPersonalPath(@"/Users/fixture/Pictures/family/a.png",@"/Users/fixture")
        || ordinaryPersonalPath(@"/Users/fixture/Library/cache/a.png",@"/Users/fixture")
        || ordinaryPersonalPath(@"/Users/fixture/Pictures/.cache/a.png",@"/Users/fixture")
        || ordinaryPersonalPath(@"/Users/fixture/Pictures/x.photoslibrary/a.png",@"/Users/fixture")
        || ordinaryPersonalPath(@"/Users/fixture2/Pictures/a.png",@"/Users/fixture")
        || ordinaryPersonalPath(@"/System/Library/a.png",@"/Users/fixture")) return 1;
    if (exactValue(@0,@NO) || exactValue(@0,@0.0)) return 1;
    // Receipt-qualified mode is strictly a previously observed known origin,
    // not an arbitrary static baseline. Exercise exact opaque native values,
    // typed public options, URL, source and authority matching without any
    // real read APIs or user file contents.
    uint8_t seed[32]={9};NSData *hash=[NSData dataWithBytes:seed length:sizeof(seed)];
    NSString *knownPath=@"/fixture/LiveWall-static-wallpaper.png",*url=@"file:///fixture/LiveWall-static-wallpaper.png";
    NSDictionary *identity=@{@"boot":@"fixture",@"space_number":@42};
    NSDictionary *chosen=@{@"path":knownPath,@"sha256":hexHash(hash),@"device":@7,@"inode":@8,@"size":@9,@"mtime_s":@10,@"mtime_ns":@11,@"ctime_s":@12,@"ctime_ns":@13};
    NSDictionary *source=@{@"path":knownPath,@"sha256":hash,@"type":@"png",@"device":@7,@"inode":@8,@"size":@9,@"mtime_sec":@10,@"mtime_ns":@11,@"ctime_sec":@12,@"ctime_ns":@13};
    NSDictionary *opaque=@{@"ImageFilePath":knownPath,@"Placement":@"opaque-placement",@"BackgroundColor":@[@0.0,@0.0,@0.0],@"OpaqueFixture":@[@1,@YES]};
    NSDictionary *pathRead=@{@"path":knownPath,@"device":@7,@"inode":@8,@"length":@9,@"modified_seconds":@10,@"modified_nanos":@11};
    NSDictionary *r=@{@"native":opaque,@"public":publicOptions(raw),@"path":pathRead};
    NSDictionary *actual=@{@"readback":r,@"url":url};
    NSDictionary *pending=@{@"v":@1,@"phase":@"pending",@"authority":identity,@"chosen":chosen,@"url":url,@"public":publicOptions(raw)};
    NSDictionary *confirmed=@{@"v":@1,@"phase":@"confirmed",@"authority":identity,@"chosen":chosen,@"actual":actual,@"options_equal":@NO,@"trial_shape_eligible":@NO,@"setter_returned":@YES};
    NSDictionary *receipt=@{@"authority":identity,@"chosen":chosen,@"actual":actual};
    NSDictionary *snapshot=@{@"readback":r,@"url":url,@"source":source};
    if (!receiptRecords(pending,confirmed,hash,knownPath)||!receiptObservationMatches(receipt,identity,snapshot)
        ||receiptObservationMatches(receipt,@{@"boot":@"changed"},snapshot)||receiptRecords(pending,confirmed,hash,@"/fixture/other.png"))return 1;
    NSMutableDictionary *invalid=[confirmed mutableCopy];invalid[@"setter_returned"]=@NO;
    if(receiptRecords(pending,invalid,hash,knownPath))return 1;
    NSMutableDictionary *change=[snapshot mutableCopy];change[@"url"]=@"file:///fixture/other.png";
    if(receiptObservationMatches(receipt,identity,change))return 1;
    NSMutableDictionary *changedSource=[source mutableCopy];changedSource[@"mtime_ns"]=@12;change=[snapshot mutableCopy];change[@"source"]=changedSource;
    if(receiptObservationMatches(receipt,identity,change))return 1;
    NSMutableDictionary *changedNative=[opaque mutableCopy];changedNative[@"OpaqueFixture"]=@[@1,@NO];NSMutableDictionary *changedRead=[r mutableCopy];changedRead[@"native"]=changedNative;change=[snapshot mutableCopy];change[@"readback"]=changedRead;
    if(receiptObservationMatches(receipt,identity,change))return 1;
    NSMutableDictionary *changedPublic=[r[@"public"] mutableCopy];[changedPublic removeObjectForKey:NSWorkspaceDesktopImageFillColorKey];changedRead=[r mutableCopy];changedRead[@"public"]=changedPublic;change=[snapshot mutableCopy];change[@"readback"]=changedRead;
    if(receiptObservationMatches(receipt,identity,change)||receiptToken(@"../oopsx")||receiptToken(@"short")||!receiptToken(@"ab12CD34"))return 1;
    if (!exactURL(@"file:///fixture/image.png",@"/fixture/image.png") || exactURL(@"https://example.test/image.png",@"/fixture/image.png")
        || exactURL(@"file:///fixture/image.png?x=1",@"/fixture/image.png")) return 1;
    puts("trial-fixtures-ok"); return 0;
}

static int journalFixtures(NSString *path) {
    NSString *parent=path.stringByDeletingLastPathComponent;
    if (![path.lastPathComponent isEqual:@"journal"] || ![parent.stringByDeletingLastPathComponent isEqual:@"/private/tmp"]
        || ![parent.lastPathComponent hasPrefix:@"lw-default-space-trial-build."] || !canonicalPath(path)) return 1;
    int fd=open(path.fileSystemRepresentation,O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC);
    if (fd<0) return 1;
    NSDictionary *root=rootIdentity(fd,path),*a=imageProof([path stringByAppendingPathComponent:@"a.png"]),*b=imageProof([path stringByAppendingPathComponent:@"b.png"]);
    if (!root || !a || !b || [a[@"sha256"] isEqual:b[@"sha256"]]) {close(fd);return 1;}
    NSDictionary *first=@{@"root":root,@"fixture":@1},*second=@{@"root":root,@"fixture":@2};
    struct stat one={0},two={0},observed={0};
    BOOL ok=saveJournal(fd,path,first,&one,NO) && exactValue(readJournal(fd,&observed),first) && sameNote(&one,&observed)
        && !saveJournal(fd,path,second,&two,NO);
    two=one;
    ok=ok && saveJournal(fd,path,second,&two,YES) && !saveJournal(fd,path,first,&one,YES)
        && exactValue(readJournal(fd,&observed),second) && sameNote(&two,&observed);
    // A symlinked journal must never be followed or replaced. All leaves in
    // this case belong exclusively to the disposable compile fixture.
    if (ok) {
        int sentinel=openat(fd,"sentinel",O_WRONLY|O_CREAT|O_EXCL|O_NOFOLLOW|O_CLOEXEC,0600);
        NSData *bytes=[@"sentinel" dataUsingEncoding:NSUTF8StringEncoding];
        ok=sentinel>=0 && writeAllFD(sentinel,bytes) && fsync(sentinel)==0;
        if (sentinel>=0)close(sentinel);
        ok=ok && fstatat(fd,kJournal,&observed,AT_SYMLINK_NOFOLLOW)==0 && sameNote(&two,&observed)
            && unlinkat(fd,kJournal,0)==0 && symlinkat("sentinel",fd,kJournal)==0 && fsync(fd)==0
            && !readJournal(fd,&observed) && !saveJournal(fd,path,first,&observed,NO);
        sentinel=openat(fd,"sentinel",O_RDONLY|O_NOFOLLOW|O_CLOEXEC);
        struct stat note={0};
        ok=ok && sentinel>=0 && fstat(sentinel,&note)==0 && [readExactFD(sentinel,&note,64) isEqual:bytes];
        if (sentinel>=0)close(sentinel);
    }
    close(fd);if (!ok)return 1;puts("journal-fixtures-ok");return 0;
}

int main(int argc,const char *argv[]) {
    @autoreleasepool { @try {
        if (argc==2 && !strcmp(argv[1],"--fixture-test")) return fixtureTests()?1:trialFixtures();
        if (argc==3 && !strcmp(argv[1],"--fixture-journal")) return journalFixtures([NSString stringWithUTF8String:argv[2]]);
        // Private existing receipt/new chosen-file proof only; this command
        // deliberately never resolves or invokes any native session/desktop
        // read API and never invokes the setter.
        if (argc==3 && !strcmp(argv[1],"--verify-known-receipt") && getuid()!=0 && getuid()==geteuid()) {
            NSDictionary *receipt=loadKnownReceipt([NSString stringWithUTF8String:argv[2]],nil);
            NSDictionary *source=receipt?imageProof(knownStaticPath()):nil;
            if (!receipt || !ownedPersonalOriginal(source) || !receiptSourceMatches(receipt[@"chosen"],source))return report(@"blocked",@"none",@"known-receipt-unverified");
            return report(@"ok",@"none",@"none");
        }
        if (argc<3 || getuid()==0 || getuid()!=geteuid()) return report(@"blocked",@"none",@"invalid-input");
        NSString *step=[NSString stringWithUTF8String:argv[1]];
        char *end=NULL;errno=0;long parsed=strtol(argv[2],&end,10);
        if (errno||!end||*end||parsed<=0||parsed>INT_MAX) return report(@"blocked",@"none",@"invalid-input");
        ReadApis apis={0}; if (!loadReadApis(&apis)) return report(@"blocked",@"none",@"read-api-unavailable");
        if ([step isEqual:@"--inspect"] && argc==3) return prepare(apis,(pid_t)parsed,-1,nil,YES,nil);
        if ([step isEqual:@"--inspect-known"] && argc==4) return prepare(apis,(pid_t)parsed,-1,nil,YES,[NSString stringWithUTF8String:argv[3]]);
        if ((argc!=4&&argc!=5) || ![@[@"--prepare",@"--prepare-known",@"--apply-a",@"--apply-b",@"--restore",@"--recover"] containsObject:step]) return report(@"blocked",@"none",@"invalid-input");
        NSString *root=[NSString stringWithUTF8String:argv[3]];int fd=openRoot(root);
        if (fd<0) return report(@"blocked",@"unknown",@"root-unverified");
        int result=2;
        NSString *token=argc==5?[NSString stringWithUTF8String:argv[4]]:nil;
        if ([step isEqual:@"--prepare"] && !token) result=prepare(apis,(pid_t)parsed,fd,root,NO,nil);
        else if ([step isEqual:@"--prepare-known"] && token) result=prepare(apis,(pid_t)parsed,fd,root,NO,token);
        else {
            struct stat version={0};NSMutableDictionary *state=[readJournal(fd,&version) mutableCopy];
            if (!stateShape(state,rootIdentity(fd,root),root) || (knownMode(state)!= (token!=nil)) || (token&&![state[@"receipt"][@"token"] isEqual:token])) result=report(@"blocked",@"unknown",@"journal-unverified");
            else if ([step isEqual:@"--recover"]) result=reconcile(apis,(pid_t)parsed,fd,root,state,&version);
            else result=applyStep(apis,(pid_t)parsed,fd,root,state,&version,step);
        }
        close(fd);return result;
    } @catch (__unused NSException *e) { return report(@"blocked",@"unknown",@"native-trial-failed"); } }
}
