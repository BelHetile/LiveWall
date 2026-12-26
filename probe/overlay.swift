import AppKit

// A clear window over the whole screen that lets the mouse through, as screen tools and pets put there.
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let window = NSWindow(contentRect: NSScreen.screens[0].frame, styleMask: .borderless, backing: .buffered, defer: false)
window.level = .floating
window.isOpaque = false
window.backgroundColor = .clear
window.ignoresMouseEvents = true
window.collectionBehavior = [.canJoinAllSpaces]
window.orderFrontRegardless()
Timer.scheduledTimer(withTimeInterval: 12, repeats: false) { _ in exit(0) }
app.run()
