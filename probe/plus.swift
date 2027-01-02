import AppKit

// plus: how AppKit draws a colored button in a window that is in front and in one that is not, with its picture and title
// colored in different ways. Writes out/plus-<appearance>-<state>.png.
let app = NSApplication.shared; app.setActivationPolicy(.regular); app.finishLaunching(); app.activate(ignoringOtherApps: true)
func wait(_ seconds: Double) { let end = Date().addingTimeInterval(seconds); while Date() < end { if let event = app.nextEvent(matching: .any, until: min(end, Date().addingTimeInterval(0.02)), inMode: .default, dequeue: true) { app.sendEvent(event) } } }
func snap(_ name: String) { let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture"); p.arguments = ["-x", "-R", "60,60,720,420", "out/plus-\(name).png"]; try? p.run(); p.waitUntilExit() }
let violet = NSColor(srgbRed: 0.53, green: 0.42, blue: 0.63, alpha: 1)
let config = NSImage.SymbolConfiguration(pointSize: 13, weight: .regular)
func plain() -> NSImage { NSImage(systemSymbolName: "plus", accessibilityDescription: nil)!.withSymbolConfiguration(config)! }
func white() -> NSImage { plain().withSymbolConfiguration(NSImage.SymbolConfiguration(paletteColors: [.white]))! }
func button(_ title: String, _ how: Int) -> NSButton {
    let one = NSButton(title: title, target: nil, action: nil); one.bezelStyle = .push; one.controlSize = .large
    one.image = how == 0 ? white() : plain(); one.imagePosition = title.isEmpty ? .imageOnly : .imageLeading; one.bezelColor = violet
    if how != 2 { one.contentTintColor = .white }
    if how == 0 || how == 1 || how == 4 { one.attributedTitle = NSAttributedString(string: title, attributes: [.foregroundColor: NSColor.white, .font: NSFont.systemFont(ofSize: 13)]) }
    if how == 4 { one.image = plain(); one.image?.isTemplate = true }
    return one
}
let names = ["0 palette + tint + styled title", "1 tint + styled title", "2 only the bezel", "3 tint", "4 template + tint + styled title"]
for dark in [false, true] {
    app.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    let window = NSWindow(contentRect: NSRect(x: 80, y: NSScreen.main!.frame.height - 480, width: 680, height: 380), styleMask: [.titled, .closable], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false; window.title = "Buttons"
    let rows = names.enumerated().map { at, name -> NSView in
        let off = button("Set", at); off.isEnabled = false
        let row = NSStackView(views: [NSTextField(labelWithString: name), button("", at), button("Set as Wallpaper", at), off]); row.spacing = 16; return row
    }
    let stack = NSStackView(views: rows); stack.orientation = .vertical; stack.alignment = .leading; stack.spacing = 18; stack.edgeInsets = NSEdgeInsets(top: 20, left: 20, bottom: 20, right: 20)
    window.contentView = stack; window.makeKeyAndOrderFront(nil); app.activate(ignoringOtherApps: true); wait(1.2)
    snap("\(dark ? "dark" : "light")-front key \(window.isKeyWindow)".replacingOccurrences(of: " ", with: "-"))
    let other = NSWindow(contentRect: NSRect(x: 900, y: 200, width: 200, height: 100), styleMask: [.titled], backing: .buffered, defer: false); other.isReleasedWhenClosed = false
    other.makeKeyAndOrderFront(nil); wait(1.2)
    snap("\(dark ? "dark" : "light")-behind key \(window.isKeyWindow)".replacingOccurrences(of: " ", with: "-"))
    other.orderOut(nil); window.orderOut(nil); wait(0.2)
}
print(ProcessInfo.processInfo.operatingSystemVersionString)
