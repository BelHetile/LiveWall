import AppKit

// mini FOLDER: whether the Dock shows something new for a window that is already minimized, and what opens from there.
let app = NSApplication.shared
app.setActivationPolicy(.regular)
app.finishLaunching()
let folder = CommandLine.arguments[1]
func wait(_ seconds: Double) {
    let end = Date().addingTimeInterval(seconds)
    while Date() < end {
        if let event = app.nextEvent(matching: .any, until: Date().addingTimeInterval(0.02), inMode: .default, dequeue: true) { app.sendEvent(event) }
    }
}
func shot(_ name: String) {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    process.arguments = ["-x", "\(folder)/\(name).png"]
    try? process.run()
    process.waitUntilExit()
}
func plain(_ color: NSColor) -> NSImage {
    NSImage(size: NSSize(width: 256, height: 256), flipped: false) { rect in color.setFill(); rect.fill(); return true }
}
let window = NSWindow(contentRect: NSRect(x: 300, y: 300, width: 500, height: 400), styleMask: [.titled, .miniaturizable, .closable], backing: .buffered, defer: false)
window.contentView!.wantsLayer = true
window.contentView!.layer!.backgroundColor = NSColor.red.cgColor
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
wait(1.5)
window.miniaturize(nil)
wait(3)
shot("mini-1-red")
window.contentView!.layer!.backgroundColor = NSColor.green.cgColor
wait(2)
shot("mini-2-content-green")
window.miniwindowImage = plain(.blue)
wait(2)
shot("mini-3-image-blue")
window.miniwindowImage = nil
wait(2)
shot("mini-4-no-image")
window.miniwindowImage = plain(.yellow)
wait(1)
window.deminiaturize(nil)
wait(0.12)
shot("mini-5-opening")
wait(1.5)
shot("mini-6-open")
window.miniwindowImage = nil
window.miniaturize(nil)
wait(2.5)
shot("mini-7-minimized-again")
print("done, miniaturized \(window.isMiniaturized), image \(window.miniwindowImage.map { "\($0.size)" } ?? "none")")
