import AppKit
import WebKit

// pageshot: in which states a page gives no picture of itself. The states are those of a web wallpaper.
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let begin = Date()
func say(_ text: String) { print(String(format: "%6.1f s: ", Date().timeIntervalSince(begin)) + text); fflush(stdout) }
func wait(_ seconds: Double) { RunLoop.main.run(until: Date().addingTimeInterval(seconds)) }
func window() -> NSWindow {
    let window = NSWindow(contentRect: CGRect(x: 40, y: 140, width: 640, height: 400), styleMask: [.borderless], backing: .buffered, defer: false)
    window.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopWindow)) + 1); window.contentView!.wantsLayer = true; window.orderFrontRegardless()
    return window
}
func page(in window: NSWindow) -> WKWebView {
    let web = WKWebView(frame: window.contentView!.bounds, configuration: WKWebViewConfiguration())
    window.contentView!.addSubview(web)
    web.loadHTMLString("<body style='margin:0;background:#2a6'><h1>page</h1><script>let n=0;setInterval(()=>{document.querySelector('h1').textContent=++n},50)</script>", baseURL: nil)
    return web
}
/// The answer is written down when it comes, also if the page is gone by then.
func shoot(_ web: WKWebView, _ what: String, width: Double = 640) {
    let settings = WKSnapshotConfiguration(); settings.afterScreenUpdates = false; settings.snapshotWidth = NSNumber(value: width)
    let asked = Date()
    web.takeSnapshot(with: settings) { image, error in
        let error = error as NSError?
        say("\(what): \(image.map { "picture \(Int($0.size.width))x\(Int($0.size.height))" } ?? "no picture")\(error.map { ", \($0.domain) \($0.code) \($0.localizedDescription)" } ?? "") after \(String(format: "%.2f", Date().timeIntervalSince(asked))) s")
    }
}
let first = window(), second = window()
var web: WKWebView? = page(in: first); wait(2)
shoot(web!, "shown"); wait(1)
web!.alphaValue = 0; shoot(web!, "clear"); wait(1); web!.alphaValue = 1
web!.isHidden = true; shoot(web!, "just hidden"); wait(3); shoot(web!, "hidden for 3 s"); wait(1); web!.isHidden = false
shoot(web!, "just shown again"); wait(1)
second.contentView!.addSubview(web!); shoot(web!, "moved to another window"); wait(1)
web!.isHidden = true; wait(1); first.contentView!.addSubview(web!); shoot(web!, "moved while hidden"); wait(1); web!.isHidden = false
web!.setAllMediaPlaybackSuspended(true) {}; shoot(web!, "hushed"); wait(1)
first.orderOut(nil); wait(1); shoot(web!, "window away"); wait(1); first.orderFrontRegardless()
shoot(web!, "no width", width: 0); wait(1)
for _ in 0..<5 { shoot(web!, "five at once") }; wait(1)
web!.evaluateJavaScript("for(const end=Date.now()+2500;Date.now()<end;);") { _, _ in }; shoot(web!, "while the page is busy for 2.5 s"); wait(4)
shoot(web!, "closed meanwhile"); web!.stopLoading(); web!.removeFromSuperview(); web = nil; wait(2)
web = page(in: first); shoot(web!, "before it has loaded"); wait(2)
shoot(web!, "another page meanwhile"); web!.loadHTMLString("<h1>other</h1>", baseURL: nil); wait(2)
let pid = (web!.value(forKey: "_webProcessIdentifier") as? NSNumber)?.int32Value ?? 0
shoot(web!, "process killed meanwhile (\(pid > 0))"); if pid > 0 { kill(pid, SIGKILL) }; wait(2)
say("end")
