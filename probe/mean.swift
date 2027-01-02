import AppKit
import AVFoundation
// The mean color of six bars, over all their pixels, as macOS shows a picture or the first frame of a video.
let space = CGColorSpace(name: CGColorSpace.sRGB)!
for path in CommandLine.arguments.dropFirst() {
    let url = URL(fileURLWithPath: path)
    let image: CGImage
    if path.hasSuffix(".gif") || path.hasSuffix(".png") { image = CGImageSourceCreateImageAtIndex(CGImageSourceCreateWithURL(url as CFURL, nil)!, 0, nil)! }
    else { image = try! AVAssetImageGenerator(asset: AVURLAsset(url: url)).copyCGImage(at: .zero, actualTime: nil) }
    let w = image.width, h = image.height
    var data = [UInt8](repeating: 0, count: w * h * 4)
    let context = CGContext(data: &data, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    context.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
    let bars = (0..<6).map { bar -> String in
        var sum = [0, 0, 0], count = 0
        for y in stride(from: 20, to: h - 20, by: 1) { for x in (bar * w / 6 + 15)..<((bar + 1) * w / 6 - 15) { let i = (y * w + x) * 4; for c in 0..<3 { sum[c] += Int(data[i + c]) }; count += 1 } }
        return "(" + sum.map { "\($0 / count)" }.joined(separator: ",") + ")"
    }
    print((path as NSString).lastPathComponent, "\(w)x\(h)", image.colorSpace?.name ?? "-" as CFString, bars.joined(separator: " "))
}
