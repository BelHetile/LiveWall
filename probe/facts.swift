import AppKit
import CoreGraphics
import Foundation
import Security

// facts: what macOS says about the session, the displays and the desktops.
typealias Connection = @convention(c) () -> UInt32
typealias Spaces = @convention(c) (UInt32) -> Unmanaged<CFArray>?
let everywhere = UnsafeMutableRawPointer(bitPattern: -2)
let connection = unsafeBitCast(dlsym(everywhere, "CGSMainConnectionID")!, to: Connection.self)
let spaces = unsafeBitCast(dlsym(everywhere, "CGSCopyManagedDisplaySpaces")!, to: Spaces.self)

let session = CGSessionCopyCurrentDictionary() as? [String: Any] ?? [:]
print("session keys: \(session.keys.sorted().joined(separator: ", "))")
print("lock flag: \(session["CGSSessionScreenIsLocked"].map { "\($0)" } ?? "absent")")
var id = SecuritySessionId(), bits = SessionAttributeBits()
print("security session: \(SessionGetInfo(callerSecuritySession, &id, &bits)) attributes \(String(bits.rawValue, radix: 16))")
print("separate spaces: \(NSScreen.screensHaveSeparateSpaces)")
for screen in NSScreen.screens {
    let number = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as! CGDirectDisplayID
    let uuid = CGDisplayCreateUUIDFromDisplayID(number).takeRetainedValue()
    print("screen \(number) \(screen.localizedName) \(screen.frame) @\(screen.backingScaleFactor) main \(number == CGMainDisplayID()) \(CFUUIDCreateString(nil, uuid)!) mirrored \(CGDisplayIsInMirrorSet(number)) asleep \(CGDisplayIsAsleep(number))")
}
for display in spaces(connection())?.takeRetainedValue() as? [[String: Any]] ?? [] {
    let current = display["Current Space"] as? [String: Any] ?? [:]
    let list = display["Spaces"] as? [[String: Any]] ?? []
    let short = { (one: [String: Any]) in "id64 \(one["id64"] ?? "-") type \(one["type"] ?? "-") uuid '\(one["uuid"] ?? "-")'" }
    print("display \(display["Display Identifier"] ?? "-"), current: \(short(current)), \(list.count) desktops:")
    for one in list { print("   \(short(one))") }
}
