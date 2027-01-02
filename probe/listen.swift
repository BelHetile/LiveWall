import AppKit

// listen SECONDS: what macOS tells an app while the screen goes to somebody else.
setvbuf(stdout, nil, _IOLBF, 0)
let app = NSApplication.shared
app.setActivationPolicy(.prohibited)
let began = Date()
func say(_ text: String) { print(String(format: "%6.2f", Date().timeIntervalSince(began)), text) }
let workspace = NSWorkspace.shared.notificationCenter
for name in [NSWorkspace.sessionDidResignActiveNotification, NSWorkspace.sessionDidBecomeActiveNotification, NSWorkspace.screensDidSleepNotification, NSWorkspace.screensDidWakeNotification, NSWorkspace.activeSpaceDidChangeNotification] {
    workspace.addObserver(forName: name, object: nil, queue: .main) { say("workspace \($0.name.rawValue)") }
}
for name in ["com.apple.screenIsLocked", "com.apple.screenIsUnlocked", "com.apple.screensaver.didstart", "com.apple.screensaver.didstop", "com.apple.fastUserSwitching", "com.apple.sessionDidMoveOffConsole", "com.apple.sessionDidMoveOnConsole"] {
    DistributedNotificationCenter.default().addObserver(forName: Notification.Name(name), object: nil, queue: .main) { say("distributed \($0.name.rawValue)") }
}
NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { _ in say("screen parameters") }
var last = ""
Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { _ in
    let session = CGSessionCopyCurrentDictionary() as? [String: Any] ?? [:]
    let now = ["kCGSSessionOnConsoleKey", "CGSSessionScreenIsLocked", "kCGSessionLoginDoneKey"].map { "\($0)=\(session[$0] ?? "-")" }.joined(separator: " ") + " screens \(NSScreen.screens.count)"
    if now != last { say(now); last = now }
}
DispatchQueue.main.asyncAfter(deadline: .now() + (Double(CommandLine.arguments[1]) ?? 20)) { say("end"); exit(0) }
app.run()