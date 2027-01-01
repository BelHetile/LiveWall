import AppKit

// poll SECONDS: what macOS tells about the picture of the first desktop, every time the answer changes.
typealias CopyFn = @convention(c) (UInt32, Int32, CFString) -> Unmanaged<CFDictionary>?
let services = dlopen("/System/Library/Frameworks/ApplicationServices.framework/Frameworks/HIServices.framework/HIServices", RTLD_LAZY)
let copy = unsafeBitCast(dlsym(services, "DesktopPictureCopyDisplayForSpace")!, to: CopyFn.self)
let id = CGMainDisplayID(), began = Date(), limit = Double(CommandLine.arguments.dropFirst().first ?? "5") ?? 5
var last = "", said: [String] = [], longest = 0.0
while Date().timeIntervalSince(began) < limit {
    let asked = Date()
    let answer = copy(id, 0, "" as CFString)?.takeRetainedValue() as NSDictionary?
    longest = max(longest, Date().timeIntervalSince(asked))
    let now = answer.map { $0.count == 0 ? "EMPTY" : (($0["ImageFilePath"] as? String).map { ($0 as NSString).lastPathComponent } ?? "no file") } ?? "NOTHING"
    if now != last { said.append(String(format: "%.2f s %@", asked.timeIntervalSince(began), now)); last = now }
    usleep(10_000)
}
print(said.joined(separator: ", "), String(format: "(slowest answer %.0f ms)", longest * 1000))