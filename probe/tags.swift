import AVFoundation
// What the file says about its colors, and what the decoder writes on the pictures.
func short(_ value: Any?) -> String { value.map { "\($0)" } ?? "-" }
for path in CommandLine.arguments.dropFirst() {
    let asset = AVURLAsset(url: URL(fileURLWithPath: path))
    guard let track = asset.tracks(withMediaType: .video).first else { print("\(path): no track"); continue }
    let description = track.formatDescriptions.first as! CMFormatDescription
    let extensions = CMFormatDescriptionGetExtensions(description) as? [String: Any] ?? [:]
    let reader = try! AVAssetReader(asset: asset)
    let output = AVAssetReaderTrackOutput(track: track, outputSettings: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange])
    reader.add(output); reader.startReading()
    var buffer: CVPixelBuffer?
    while let sample = output.copyNextSampleBuffer() { buffer = CMSampleBufferGetImageBuffer(sample); if buffer != nil { break } }
    let all = buffer.flatMap { CVBufferCopyAttachments($0, .shouldPropagate) as? [String: Any] } ?? [:]
    print("\((path as NSString).lastPathComponent): file \(short(extensions["CVImageBufferColorPrimaries"])) \(short(extensions["CVImageBufferTransferFunction"])) \(short(extensions["CVImageBufferYCbCrMatrix"])) bits \(short(extensions["BitsPerComponent"])) full \(short(extensions["FullRangeVideo"])) | picture \(short(all["CVImageBufferColorPrimaries"])) \(short(all["CVImageBufferTransferFunction"])) \(short(all["CVImageBufferYCbCrMatrix"]))")
}
