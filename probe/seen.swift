import AppKit
import WebKit

// seen: whether a page draws (two frames after it has loaded) while its window is clear, covered, away or on no desktop.
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let begin = Date()
func say(_ text: String) { print(String(format: "%6.2f s: ", Date().timeIntervalSince(begin)) + text); fflush(stdout) }
app.finishLaunching()
func wait(_ seconds: Double) { let end = Date().addingTimeInterval(seconds); while Date() < end { if let event = app.nextEvent(matching: .any, until: min(end, Date().addingTimeInterval(0.02)), inMode: .default, dequeue: true) { app.sendEvent(event) } } }
final class Ear: NSObject, WKScriptMessageHandler {
    var told: [String] = []; let since = Date()
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) { told.append(String(format: "%@ %.2f", "\(message.body)", Date().timeIntervalSince(since))) }
}
let desktop = Int(CGWindowLevelForKey(.desktopIconWindow)) + 1
func window(_ level: Int, _ frame: CGRect = CGRect(x: 40, y: 140, width: 640, height: 400)) -> NSWindow {
    let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
    window.level = NSWindow.Level(rawValue: level); window.contentView!.wantsLayer = true; window.isReleasedWhenClosed = false
    return window
}
func try_(_ what: String, in one: NSWindow, view alpha: Double = 0, detection: Bool = true, then: ((NSWindow) -> Void)? = nil) {
    let configuration = WKWebViewConfiguration(), ear = Ear()
    configuration.userContentController.addUserScript(WKUserScript(source: """
    window.addEventListener('load', () => { const tell = note => window.webkit.messageHandlers.livewall.postMessage(note); tell('load'); requestAnimationFrame(() => requestAnimationFrame(() => tell('drawn'))); });
    """, injectionTime: .atDocumentStart, forMainFrameOnly: true))
    configuration.userContentController.add(ear, name: "livewall")
    let web = WKWebView(frame: one.contentView!.bounds, configuration: configuration); web.alphaValue = alpha
    if !detection { let on = NSSelectorFromString("_setWindowOcclusionDetectionEnabled:"); say("   can turn the detection off: \(web.responds(to: on))"); if web.responds(to: on) { typealias Set = @convention(c) (AnyObject, Selector, Bool) -> Void; unsafeBitCast(web.method(for: on), to: Set.self)(web, on, false) } }
    one.contentView!.addSubview(web)
    web.loadHTMLString("<!doctype html><style>*{margin:0}html{background:#103060}body{height:100vh}</style><body></body>", baseURL: nil)
    wait(2.5)
    say("\(what): window seen \(one.occlusionState.contains(.visible)), told: \(ear.told)")
    if let then { then(one); wait(1.5); say("   then: window seen \(one.occlusionState.contains(.visible)), told: \(ear.told)") }
    web.removeFromSuperview(); configuration.userContentController.removeAllScriptMessageHandlers()
}
say("\(ProcessInfo.processInfo.operatingSystemVersionString)")
let plain = window(desktop); plain.orderFrontRegardless(); try_("plain window", in: plain, view: 1); try_("clear page", in: plain)
let clear = window(desktop); clear.alphaValue = 0; clear.orderFrontRegardless(); try_("clear window", in: clear) { $0.alphaValue = 1 }
let cover = window(desktop + 1); cover.backgroundColor = .red; cover.isOpaque = true; cover.orderFrontRegardless()
wait(1); try_("covered window", in: plain) { _ in cover.orderOut(nil) }
cover.orderFrontRegardless(); wait(1); try_("covered window without the detection", in: plain, detection: false); cover.orderOut(nil)
plain.orderOut(nil); try_("window away", in: plain) { $0.orderFrontRegardless() }
plain.orderOut(nil); try_("window away without the detection", in: plain, detection: false)
say("end")
