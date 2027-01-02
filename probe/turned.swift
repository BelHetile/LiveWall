import CoreGraphics
import Foundation
import ImageIO

// turned: what two ways of turning a picture by its orientation cost it. Arguments: pictures.
func add(_ input: URL, _ output: URL, _ value: Int) -> String {
    guard let source = CGImageSourceCreateWithURL(input as CFURL, nil), let kind = CGImageSourceGetType(source),
          let target = CGImageDestinationCreateWithURL(output as CFURL, kind, 1, nil) else { return "cannot open" }
    CGImageDestinationAddImageFromSource(target, source, 0, [kCGImagePropertyOrientation: value] as CFDictionary)
    return CGImageDestinationFinalize(target) ? "ok" : "failed"
}
func copy(_ input: URL, _ output: URL, _ value: Int) -> String {
    guard let source = CGImageSourceCreateWithURL(input as CFURL, nil), let kind = CGImageSourceGetType(source),
          let target = CGImageDestinationCreateWithURL(output as CFURL, kind, 1, nil) else { return "cannot open" }
    var error: Unmanaged<CFError>?
    let options = [kCGImageDestinationOrientation: value, kCGImageDestinationMergeMetadata: true] as [CFString: Any]
    let done = CGImageDestinationCopyImageSource(target, source, options as CFDictionary, &error)
    return done ? "ok" : "failed \(error.map { String(describing: $0.takeRetainedValue()) } ?? "")"
}
func pixels(_ url: URL) -> ([UInt8], Int, Int, Int)? {
    guard let source = CGImageSourceCreateWithURL(url as CFURL, nil), let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else { return nil }
    let orientation = (CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any])?[kCGImagePropertyOrientation] as? Int ?? 1
    var bytes = [UInt8](repeating: 0, count: image.width * image.height * 4)
    let space = CGColorSpace(name: CGColorSpace.sRGB)!
    let context = CGContext(data: &bytes, width: image.width, height: image.height, bitsPerComponent: 8, bytesPerRow: image.width * 4, space: space, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
    context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    return (bytes, image.width, image.height, orientation)
}
func loss(_ a: [UInt8], _ b: [UInt8]) -> String {
    guard a.count == b.count else { return "other size" }
    var sum = 0.0, most = 0
    for i in 0..<a.count where i % 4 != 3 { let d = Int(a[i]) - Int(b[i]); sum += Double(d * d); most = max(most, abs(d)) }
    return sum == 0 ? "identical" : String(format: "PSNR %.1f dB, most %d", 10 * log10(255 * 255 / (sum / Double(a.count / 4 * 3))), most)
}
func about(_ url: URL) -> String {
    guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return "?" }
    let all = (CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]) ?? [:]
    let groups = all.filter { $0.value is NSDictionary }.map { "\($0.key)".replacingOccurrences(of: "{", with: "").replacingOccurrences(of: "}", with: "") + " \(($0.value as! NSDictionary).count)" }.sorted().joined(separator: ", ")
    return "images \(CGImageSourceGetCount(source)), profile \(all[kCGImagePropertyProfileName] ?? "-"), dpi \(all[kCGImagePropertyDPIWidth] ?? "-"), depth \(all[kCGImagePropertyDepth] ?? "-"), \(groups)"
}
let size = { (url: URL) in ((try? FileManager.default.attributesOfItem(atPath: url.path))?[.size] as? Int ?? 0) / 1024 }
for path in CommandLine.arguments.dropFirst() {
    let original = URL(fileURLWithPath: path)
    guard let first = pixels(original) else { print("\(path): unreadable"); continue }
    print("\(original.lastPathComponent): \(first.1)x\(first.2), orientation \(first.3), \(size(original)) KB, \(about(original))")
    for (name, way) in [("add", add), ("copy", copy)] {
        var input = original, answers = ""
        for (turn, value) in [6, 3, 8, 1].enumerated() {
            let output = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("turned-\(name)-\(turn).\(original.pathExtension)")
            try? FileManager.default.removeItem(at: output)
            let began = Date(); let answer = way(input, output, value); let took = Date().timeIntervalSince(began)
            guard let now = pixels(output) else { answers += " | \(value): \(answer), unreadable"; break }
            answers += " | \(value): \(answer), orientation \(now.3), \(loss(first.0, now.0)), \(size(output)) KB, \(String(format: "%.0f ms", took * 1000))"
            input = output
        }
        print("  \(name)\(answers)")
        print("      \(about(input))")
    }
}