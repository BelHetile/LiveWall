import AVFoundation
// Which names of colors a writer takes: one process for each, because it ends with an exception otherwise.
let a = CommandLine.arguments
let codec: AVVideoCodecType = a[4] == "hevc" ? .hevc : .h264
let url = URL(fileURLWithPath: NSTemporaryDirectory() + "combo-\(getpid()).mp4")
let writer = try! AVAssetWriter(outputURL: url, fileType: .mp4)
let settings: [String: Any] = [AVVideoCodecKey: codec, AVVideoWidthKey: 640, AVVideoHeightKey: 360, AVVideoColorPropertiesKey: [AVVideoColorPrimariesKey: a[1], AVVideoTransferFunctionKey: a[2], AVVideoYCbCrMatrixKey: a[3]]]
guard writer.canApply(outputSettings: settings, forMediaType: .video) else { print("REFUSED"); exit(1) }
let input = AVAssetWriterInput(mediaType: .video, outputSettings: settings)
let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVPixelBufferWidthKey as String: 640, kCVPixelBufferHeightKey as String: 360])
writer.add(input)
guard writer.startWriting() else { print("NOT STARTED \(writer.error!)"); exit(1) }
writer.startSession(atSourceTime: .zero)
for index in 0..<5 {
    var buffer: CVPixelBuffer?
    CVPixelBufferPoolCreatePixelBuffer(nil, adaptor.pixelBufferPool!, &buffer)
    while !input.isReadyForMoreMediaData { usleep(1000) }
    guard adaptor.append(buffer!, withPresentationTime: CMTime(value: CMTimeValue(index), timescale: 30)) else { print("NOT APPENDED \(writer.error!)"); exit(1) }
}
input.markAsFinished()
let done = DispatchSemaphore(value: 0); writer.finishWriting { done.signal() }; done.wait()
let asset = AVURLAsset(url: url)
let extensions = CMFormatDescriptionGetExtensions(asset.tracks(withMediaType: .video)[0].formatDescriptions[0] as! CMFormatDescription) as! [String: Any]
print(writer.status == .completed ? "ok" : "FAILED", extensions["CVImageBufferColorPrimaries"] ?? "-", extensions["CVImageBufferTransferFunction"] ?? "-", extensions["CVImageBufferYCbCrMatrix"] ?? "-")
try? FileManager.default.removeItem(at: url)
