import CoreMedia
import VideoToolbox

/// Decodes Annex B H.264 access units synchronously with the hardware decoder.
final class H264Decoder {
    private var session: VTDecompressionSession?
    private var format: CMVideoFormatDescription?
    private var sps = Data()
    private var pps = Data()

    func decode(_ annexB: UnsafeBufferPointer<UInt8>) -> CVPixelBuffer? {
        var avcc = Data()
        for range in Self.nalUnits(annexB) {
            let nal = UnsafeBufferPointer(rebasing: annexB[range])
            guard let header = nal.first else { continue }
            switch header & 0x1f {
            case 7: sps = Data(nal)
            case 8: pps = Data(nal)
            case 1...6:
                var length = UInt32(nal.count).bigEndian
                avcc.append(Data(bytes: &length, count: 4))
                avcc.append(contentsOf: nal)
            default: continue
            }
        }
        if !sps.isEmpty, !pps.isEmpty, needsNewSession() { createSession() }
        guard let session, let format, !avcc.isEmpty,
              let sample = Self.sampleBuffer(avcc, format: format) else { return nil }

        var output: CVPixelBuffer?
        let status = VTDecompressionSessionDecodeFrame(
            session, sampleBuffer: sample, flags: [], infoFlagsOut: nil
        ) { status, _, imageBuffer, _, _ in
            if status == noErr { output = imageBuffer }
        }
        VTDecompressionSessionWaitForAsynchronousFrames(session)
        if status != noErr {
            invalidate()
        }
        return output
    }

    private func needsNewSession() -> Bool {
        guard let format, session != nil else { return true }
        // Recreate when the stream's parameter sets change (e.g. resolution change).
        var count = 0
        var spsPtr: UnsafePointer<UInt8>?
        var spsLen = 0
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            format, parameterSetIndex: 0, parameterSetPointerOut: &spsPtr,
            parameterSetSizeOut: &spsLen, parameterSetCountOut: &count, nalUnitHeaderLengthOut: nil)
        guard let spsPtr else { return true }
        return Data(bytes: spsPtr, count: spsLen) != sps
    }

    private func createSession() {
        invalidate()
        var newFormat: CMVideoFormatDescription?
        let status = sps.withUnsafeBytes { spsBuf in
            pps.withUnsafeBytes { ppsBuf in
                let pointers = [
                    spsBuf.bindMemory(to: UInt8.self).baseAddress!,
                    ppsBuf.bindMemory(to: UInt8.self).baseAddress!,
                ]
                let sizes = [sps.count, pps.count]
                return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    allocator: kCFAllocatorDefault, parameterSetCount: 2,
                    parameterSetPointers: pointers, parameterSetSizes: sizes,
                    nalUnitHeaderLength: 4, formatDescriptionOut: &newFormat)
            }
        }
        guard status == noErr, let newFormat else { return }
        let attributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
        ]
        var newSession: VTDecompressionSession?
        VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault, formatDescription: newFormat,
            decoderSpecification: nil, imageBufferAttributes: attributes as CFDictionary,
            outputCallback: nil, decompressionSessionOut: &newSession)
        guard let newSession else { return }
        VTSessionSetProperty(newSession, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        format = newFormat
        session = newSession
    }

    private func invalidate() {
        if let session { VTDecompressionSessionInvalidate(session) }
        session = nil
    }

    private static func sampleBuffer(_ avcc: Data, format: CMVideoFormatDescription) -> CMSampleBuffer? {
        var block: CMBlockBuffer?
        guard CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: avcc.count,
            blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0,
            dataLength: avcc.count, flags: kCMBlockBufferAssureMemoryNowFlag, blockBufferOut: &block
        ) == noErr, let block else { return nil }
        avcc.withUnsafeBytes { bytes in
            _ = CMBlockBufferReplaceDataBytes(
                with: bytes.baseAddress!, blockBuffer: block, offsetIntoDestination: 0,
                dataLength: avcc.count)
        }
        var sample: CMSampleBuffer?
        var size = avcc.count
        CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault, dataBuffer: block, formatDescription: format,
            sampleCount: 1, sampleTimingEntryCount: 0, sampleTimingArray: nil,
            sampleSizeEntryCount: 1, sampleSizeArray: &size, sampleBufferOut: &sample)
        return sample
    }

    /// Byte ranges of NAL unit payloads (start codes excluded).
    static func nalUnits(_ buf: UnsafeBufferPointer<UInt8>) -> [Range<Int>] {
        var starts: [(code: Int, payload: Int)] = []
        var i = 0
        let n = buf.count
        while i + 3 <= n {
            if buf[i] == 0, buf[i + 1] == 0 {
                if buf[i + 2] == 1 { starts.append((i, i + 3)); i += 3; continue }
                if i + 4 <= n, buf[i + 2] == 0, buf[i + 3] == 1 { starts.append((i, i + 4)); i += 4; continue }
            }
            i += 1
        }
        return starts.indices.map { k in
            starts[k].payload ..< (k + 1 < starts.count ? starts[k + 1].code : n)
        }
    }
}
