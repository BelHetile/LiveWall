import AppKit
import CoreAudio
import CoreGraphics

// Runs as an app of its own, without the permissions of the console: what does it hear about the mouse?
let out = FileHandle(forWritingAtPath: ProcessInfo.processInfo.environment["OUT"] ?? "/dev/stdout")!
func say(_ text: String) { out.write((text + "\n").data(using: .utf8)!) }
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
say("os \(ProcessInfo.processInfo.operatingSystemVersionString) bundle \(Bundle.main.bundleIdentifier ?? "-")")
say("post \(CGPreflightPostEventAccess()) listen \(CGPreflightListenEventAccess()) accessibility \(AXIsProcessTrusted()) screen \(CGPreflightScreenCaptureAccess())")

final class Catcher: NSView {
    override func mouseDown(with event: NSEvent) { say("catcher down \(NSEvent.mouseLocation)") }
    override func mouseUp(with event: NSEvent) { say("catcher up \(NSEvent.mouseLocation)") }
    override func mouseDragged(with event: NSEvent) { say("catcher dragged") }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { return true }
}
let screen = NSScreen.screens[0].frame
let panel = NSPanel(contentRect: NSRect(x: screen.width * 0.7, y: screen.height * 0.4, width: 160, height: 160), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
panel.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopIconWindow)) + 1)
panel.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle]
panel.isOpaque = false
panel.backgroundColor = .clear
panel.hasShadow = false
panel.contentView = Catcher(frame: NSRect(x: 0, y: 0, width: 160, height: 160))
panel.ignoresMouseEvents = false
panel.orderFrontRegardless()

let monitor = NSEvent.addGlobalMonitorForEvents(matching: [.leftMouseDown, .leftMouseUp, .leftMouseDragged, .mouseMoved]) { event in
    say("monitor \(event.type.rawValue) window \(event.windowNumber) at \(NSEvent.mouseLocation)")
}
say("monitor \(monitor != nil)")
var last = ""
Timer.scheduledTimer(withTimeInterval: 1.0 / 30, repeats: true) { _ in
    let place = CGEvent(source: nil)?.location
    let covering = ((CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]) ?? []).filter { window in
        let layer = window[kCGWindowLayer as String] as? Int ?? 0
        guard (0..<20).contains(layer), let place, let bounds = window[kCGWindowBounds as String] as? NSDictionary, let rect = CGRect(dictionaryRepresentation: bounds) else { return false }
        return rect.contains(place)
    }.count
    let now = "polled \(place.map { "\($0)" } ?? "nowhere") combined \(CGEventSource.buttonState(.combinedSessionState, button: .left)) hid \(CGEventSource.buttonState(.hidSystemState, button: .left)) pressed \(NSEvent.pressedMouseButtons) covering \(covering)"
    if now != last { say(now); last = now }
}

// The tap on the sound of the system, as an app without permission sees it.
let description = CATapDescription(stereoGlobalTapButExcludeProcesses: [])
description.isPrivate = true
var tap = AudioObjectID(0)
say("tap \(AudioHardwareCreateProcessTap(description, &tap)) id \(tap)")
var format = AudioStreamBasicDescription()
var size = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
var address = AudioObjectPropertyAddress(mSelector: kAudioTapPropertyFormat, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
say("format \(AudioObjectGetPropertyData(tap, &address, 0, nil, &size, &format)) rate \(format.mSampleRate) channels \(format.mChannelsPerFrame) bits \(format.mBitsPerChannel) flags \(format.mFormatFlags)")
let plan: [String: Any] = [
    kAudioAggregateDeviceNameKey: "Probe", kAudioAggregateDeviceUIDKey: UUID().uuidString, kAudioAggregateDeviceIsPrivateKey: true,
    kAudioAggregateDeviceTapAutoStartKey: true,
    kAudioAggregateDeviceTapListKey: [[kAudioSubTapUIDKey: description.uuid.uuidString, kAudioSubTapDriftCompensationKey: true]],
]
var device = AudioObjectID(0)
say("device \(AudioHardwareCreateAggregateDevice(plan as CFDictionary, &device)) id \(device)")
var calls = 0
var process: AudioDeviceIOProcID?
let made = AudioDeviceCreateIOProcIDWithBlock(&process, device, nil) { _, input, _, _, _ in
    calls += 1
    if calls % 100 == 1 { say("sound call \(calls) buffers \(input.pointee.mNumberBuffers) bytes \(input.pointee.mBuffers.mDataByteSize) channels \(input.pointee.mBuffers.mNumberChannels)") }
}
say("process \(made)")
say("start \(AudioDeviceStart(device, process))")
Timer.scheduledTimer(withTimeInterval: 25, repeats: false) { _ in say("sound calls \(calls)"); exit(0) }
app.run()