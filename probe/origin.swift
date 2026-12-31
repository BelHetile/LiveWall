import AppKit

// The picture of the first desktop of the main display, through the same functions as LiveWall.
// get | set FILE | save FILE | load FILE | empty | null | png FILE | screen
typealias CopyFn = @convention(c) (UInt32, Int32, CFString) -> Unmanaged<CFDictionary>?
typealias SetFn = @convention(c) (UInt32, UnsafeRawPointer?, Int32, Int32, CFString) -> Void
let services = dlopen("/System/Library/Frameworks/ApplicationServices.framework/Frameworks/HIServices.framework/HIServices", RTLD_LAZY)
let copy = unsafeBitCast(dlsym(services, "DesktopPictureCopyDisplayForSpace")!, to: CopyFn.self)
let set = unsafeBitCast(dlsym(services, "DesktopPictureSetDisplayForSpace")!, to: SetFn.self)
let id = CGMainDisplayID()
let space = (ProcessInfo.processInfo.environment["SPACE"] ?? "") as CFString
let words = Array(CommandLine.arguments.dropFirst())

func current() -> NSDictionary? { copy(id, 0, space)?.takeRetainedValue() as NSDictionary? }
func put(_ picture: NSDictionary) {
    let held = Unmanaged.passRetained(picture as CFDictionary)
    set(id, UnsafeRawPointer(held.toOpaque()), 0, 0, space)
}

switch words.first ?? "get" {
case "get":
    let picture = current()
    print("asked:", picture.map { String(describing: $0).replacingOccurrences(of: "\n", with: " ") } ?? "nothing")
    let url = NSScreen.main.flatMap { NSWorkspace.shared.desktopImageURL(for: $0) }
    print("workspace:", url?.path ?? "nothing")
case "set":
    put(["ImageFilePath": words[1], "Placement": "FillScreen", "BackgroundColor": [0, 0, 0]])
case "save":
    let data = try! PropertyListSerialization.data(fromPropertyList: current() ?? [:], format: .binary, options: 0)
    try! data.write(to: URL(fileURLWithPath: words[1]))
case "load":
    let data = try! Data(contentsOf: URL(fileURLWithPath: words[1]))
    put(try! PropertyListSerialization.propertyList(from: data, format: nil) as! NSDictionary)
case "empty":
    put([:])
case "null":
    set(id, nil, 0, 0, space)
case "png":
    let size = 512
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
    NSColor(red: 0.13, green: 0.75, blue: 0.25, alpha: 1).setFill()
    NSRect(x: 0, y: 0, width: size, height: size).fill()
    try! bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: words[1]))
default:
    print("unknown word")
}
// The change is handed over by another thread.
usleep(300_000)
