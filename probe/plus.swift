import AppKit

// plus: how AppKit draws a colored button in a window that is in front and in one that is not, with its picture and title
// colored in different ways, on a dark and on a light color. Writes out/plus-<appearance>-<state>.png.
let app = NSApplication.shared; app.setActivationPolicy(.regular); app.finishLaunching(); app.activate(ignoringOtherApps: true)
func wait(_ seconds: Double) { let end = Date().addingTimeInterval(seconds); while Date() < end { if let event = app.nextEvent(matching: .any, until: min(end, Date().addingTimeInterval(0.02)), inMode: .default, dequeue: true) { app.sendEvent(event) } } }
func snap(_ name: String) { let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture"); p.arguments = ["-x", "-R", "60,60,720,420", "out/plus-\(name).png"]; try? p.run(); p.waitUntilExit() }
func hex(_ value: Int) -> NSColor { NSColor(srgbRed: CGFloat(value >> 16 & 255) / 255, green: CGFloat(value >> 8 & 255) / 255, blue: CGFloat(value & 255) / 255, alpha: 1) }
let config = NSImage.SymbolConfiguration(pointSize: 13, weight: .regular)
func plain() -> NSImage { NSImage(systemSymbolName: "plus", accessibilityDescription: nil)!.withSymbolConfiguration(config)! }
func button(_ title: String, _ how: Int, _ bezel: NSColor, _ text: NSColor) -> NSButton {
    let one = NSButton(title: title, target: nil, action: nil); one.bezelStyle = .push; one.controlSize = .large
    one.image = how == 0 ? plain().withSymbolConfiguration(NSImage.SymbolConfiguration(paletteColors: [text]))! : plain()
    one.imagePosition = title.isEmpty ? .imageOnly : .imageLeading; one.bezelColor = bezel
    if how != 2 { one.contentTintColor = text; one.attributedTitle = NSAttributedString(string: title, attributes: [.foregroundColor: text, .font: NSFont.systemFont(ofSize: 13)]) }
    return one
}
let names = ["0 palette + tint + title", "1 tint + title", "2 only the bezel"]
let colors: [(String, NSColor, NSColor)] = [("violet", hex(0x8675AC), .white), ("rose", hex(0xDBA2B0), .black), ("grey", hex(0xBEC2CC), .black)]
for dark in [false, true] {
    app.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    let window = NSWindow(contentRect: NSRect(x: 80, y: NSScreen.main!.frame.height - 480, width: 680, height: 380), styleMask: [.titled, .closable], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false; window.title = "Buttons"
    let rows = colors.flatMap { color, bezel, text in names.enumerated().map { at, name -> NSView in
        let off = button("Set", at, bezel, text); off.isEnabled = false
        let row = NSStackView(views: [NSTextField(labelWithString: "\(color) \(name)"), button("", at, bezel, text), button("Set as Wallpaper", at, bezel, text), off]); row.spacing = 16; return row
    } }
    let stack = NSStackView(views: rows); stack.orientation = .vertical; stack.alignment = .leading; stack.spacing = 10; stack.edgeInsets = NSEdgeInsets(top: 10, left: 20, bottom: 10, right: 20)
    window.contentView = stack; window.makeKeyAndOrderFront(nil); app.activate(ignoringOtherApps: true); wait(1.2)
    snap("\(dark ? "dark" : "light")-front")
    let other = NSWindow(contentRect: NSRect(x: 900, y: 200, width: 200, height: 100), styleMask: [.titled], backing: .buffered, defer: false); other.isReleasedWhenClosed = false
    other.makeKeyAndOrderFront(nil); wait(1.2)
    snap("\(dark ? "dark" : "light")-behind")
    other.orderOut(nil); window.orderOut(nil); wait(0.2)
}
print(ProcessInfo.processInfo.operatingSystemVersionString)
