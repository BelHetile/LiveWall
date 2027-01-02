import AVFoundation
import AppKit

// lastframe: what AVAssetImageGenerator gives near and behind the end of the picture.
for path in CommandLine.arguments.dropFirst() {
    let asset = AVURLAsset(url: URL(fileURLWithPath: path))
    let track = asset.tracks(withMediaType: .video)[0]
    let sound = asset.tracks(withMediaType: .audio).first
    print("\((path as NSString).lastPathComponent): duration \(asset.duration.seconds), picture \(track.timeRange.start.seconds)...\(track.timeRange.end.seconds), sound \(sound.map { "\($0.timeRange.start.seconds)...\($0.timeRange.end.seconds)" } ?? "-"), fps \(track.nominalFrameRate)")
    let length = asset.duration.seconds, end = track.timeRange.end.seconds
    for time in [0, end - 0.1, end - 0.01, end - 1.0 / 600, end, end + 0.01, (end + length) / 2, length - 1.0 / 600, length, length + 1].filter({ $0 >= 0 }) {
        for (name, before) in [("exact", CMTime.zero), ("0.1 s before", CMTime(value: 60, timescale: 600)), ("any before", CMTime.positiveInfinity)] {
            let generator = AVAssetImageGenerator(asset: asset)
            generator.requestedTimeToleranceBefore = before; generator.requestedTimeToleranceAfter = .zero
            var actual = CMTime.invalid
            do { _ = try generator.copyCGImage(at: CMTime(seconds: time, preferredTimescale: 600), actualTime: &actual); print(String(format: "   %.4f %@: picture of %.4f", time, name, actual.seconds)) }
            catch { print(String(format: "   %.4f %@: failed, %d", time, name, (error as NSError).code)) }
        }
    }
}