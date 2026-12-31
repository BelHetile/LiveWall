import AppKit
import ColorSync

// pics: the picture macOS keeps for every desktop of every display. pics last: the name of the last desktop of the main display.
typealias CopyFn = @convention(c) (UInt32, Int32, CFString) -> Unmanaged<CFDictionary>?
typealias Connection = @convention(c) () -> UInt32
typealias Spaces = @convention(c) (UInt32) -> Unmanaged<CFArray>?
let everywhere = UnsafeMutableRawPointer(bitPattern: -2)
let connection = unsafeBitCast(dlsym(everywhere, "CGSMainConnectionID")!, to: Connection.self)
let spaces = unsafeBitCast(dlsym(everywhere, "CGSCopyManagedDisplaySpaces")!, to: Spaces.self)
let services = dlopen("/System/Library/Frameworks/ApplicationServices.framework/Frameworks/HIServices.framework/HIServices", RTLD_LAZY)
let copy = unsafeBitCast(dlsym(services, "DesktopPictureCopyDisplayForSpace")!, to: CopyFn.self)

var ids = [CGDirectDisplayID](repeating: 0, count: 8), count: UInt32 = 0
CGGetActiveDisplayList(8, &ids, &count)
var numbers: [String: CGDirectDisplayID] = ["Main": CGMainDisplayID()]
for id in ids.prefix(Int(count)) {
    if let uuid = CGDisplayCreateUUIDFromDisplayID(id)?.takeRetainedValue() { numbers[CFUUIDCreateString(nil, uuid) as String] = id }
}
var lines: [String] = []
for display in spaces(connection())?.takeRetainedValue() as? [[String: Any]] ?? [] {
    guard let id = numbers[display["Display Identifier"] as? String ?? ""] else { continue }
    let names = (display["Spaces"] as? [[String: Any]] ?? []).filter { ($0["type"] as? Int ?? 0) == 0 }.map { $0["uuid"] as? String ?? "?" }
    if CommandLine.arguments.count > 1 {
        if id == CGMainDisplayID() { print(names.last ?? ""); exit(0) }
        continue
    }
    let shown = names.map { name -> String in
        let file = (copy(id, 0, name as CFString)?.takeRetainedValue() as NSDictionary?)?["ImageFilePath"] as? String
        let owner = file?.contains("/LiveWall/") == true ? "LiveWall" : "own"
        return "[\(name.isEmpty ? "first" : String(name.prefix(4))): \(owner) \(file.map { String(($0 as NSString).lastPathComponent.prefix(20)) } ?? "nothing")]"
    }
    lines.append("\(id == CGMainDisplayID() ? "main" : "other") \(shown.joined(separator: " "))")
}
print(lines.joined(separator: " | "))
