import AVFoundation
import AppKit

// parts: the moments a video has pictures for, and whether the first and the last one can be taken.
func picture(_ asset: AVAsset, _ time: Double, _ after: CMTime = .zero) -> String {
    let generator = AVAssetImageGenerator(asset: asset)
    generator.requestedTimeToleranceBefore = .zero; generator.requestedTimeToleranceAfter = after
    var actual = CMTime.invalid
    do { _ = try generator.copyCGImage(at: CMTime(seconds: time, preferredTimescale: 600), actualTime: &actual); return String(format: "%.4f", actual.seconds) }
    catch { return "failed \((error as NSError).code)" }
}
for path in CommandLine.arguments.dropFirst() {
    let asset = AVURLAsset(url: URL(fileURLWithPath: path))
    let track = asset.tracks(withMediaType: .video)[0]
    let parts = track.segments.map { String(format: "%@%.4f...%.4f", $0.isEmpty ? "empty " : "", $0.timeMapping.target.start.seconds, $0.timeMapping.target.end.seconds) }
    let full = track.segments.filter { !$0.isEmpty }
    let start = full.first?.timeMapping.target.start.seconds ?? 0, end = full.last?.timeMapping.target.end.seconds ?? 0
    let length = asset.duration.seconds
    print("\((path as NSString).lastPathComponent): duration \(length), parts \(parts.joined(separator: ", "))")
    print("   at 0: \(picture(asset, 0)), any after 0: \(picture(asset, 0, .positiveInfinity)), at the start of the pictures: \(picture(asset, start)), just before their end: \(picture(asset, max(start, end - 1.0 / 600))), at the end of all: \(picture(asset, length)), just before: \(picture(asset, length - 1.0 / 600))")
}