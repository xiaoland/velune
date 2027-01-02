import Foundation
import Vision

let image = URL(fileURLWithPath: CommandLine.arguments[1])
let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
request.recognitionLanguages = ["en-US"]
request.usesLanguageCorrection = false
try VNImageRequestHandler(url: image, options: [:]).perform([request])
let lines = request.results?.compactMap { $0.topCandidates(1).first?.string } ?? []
let encoded = try JSONEncoder().encode(lines)
FileHandle.standardOutput.write(encoded)
