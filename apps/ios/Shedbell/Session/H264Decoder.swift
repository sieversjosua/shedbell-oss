import CoreMedia
import VideoToolbox

/// Decodes Annex B H.264 access units synchronously with the hardware decoder.
/// Not thread-safe: use from one thread (the receive thread).
final class H264Decoder {
    private var session: VTDecompressionSession?
    private var format: CMVideoFormatDescription?
    private var sps: [UInt8] = []
    private var pps: [UInt8] = []
    /// Parameter sets the current session was created from.
    private var sessionParameters: ([UInt8], [UInt8]) = ([], [])

    deinit { invalidate() }

    func decode(_ annexB: UnsafeBufferPointer<UInt8>) -> CVPixelBuffer? {
        var avcc: [UInt8] = []
        avcc.reserveCapacity(annexB.count + 16)
        for range in Self.nalUnits(annexB) {
            let nal = annexB[range]
            guard let header = nal.first else { continue }
            switch header & 0x1f {
            case 7: sps = Array(nal)
            case 8: pps = Array(nal)
            case 1...6:
                let length = UInt32(nal.count)
                avcc.append(UInt8(truncatingIfNeeded: length >> 24))
                avcc.append(UInt8(truncatingIfNeeded: length >> 16))
                avcc.append(UInt8(truncatingIfNeeded: length >> 8))
                avcc.append(UInt8(truncatingIfNeeded: length))
                avcc.append(contentsOf: nal)
            default: continue
            }
        }
        // Recreate when the parameter sets change (e.g. the window was resized).
        if !sps.isEmpty, !pps.isEmpty, session == nil || sessionParameters != (sps, pps) {
            createSession()
        }
        guard let session, let format, !avcc.isEmpty,
              let sample = Self.sampleBuffer(avcc, format: format) else { return nil }

        var output: CVPixelBuffer?
        let status = VTDecompressionSessionDecodeFrame(
            session, sampleBuffer: sample, flags: [], infoFlagsOut: nil
        ) { status, _, imageBuffer, _, _ in
            if status == noErr { output = imageBuffer }
        }
        VTDecompressionSessionWaitForAsynchronousFrames(session)
        if status != noErr { invalidate() }
        return output
    }

    private func createSession() {
        invalidate()
        format = nil
        var newFormat: CMVideoFormatDescription?
        let status = sps.withUnsafeBufferPointer { spsBuffer in
            pps.withUnsafeBufferPointer { ppsBuffer -> OSStatus in
                guard let spsBase = spsBuffer.baseAddress, let ppsBase = ppsBuffer.baseAddress else {
                    return kCMFormatDescriptionError_InvalidParameter
                }
                return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    allocator: kCFAllocatorDefault, parameterSetCount: 2,
                    parameterSetPointers: [spsBase, ppsBase],
                    parameterSetSizes: [spsBuffer.count, ppsBuffer.count],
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
        sessionParameters = (sps, pps)
    }

    private func invalidate() {
        if let session { VTDecompressionSessionInvalidate(session) }
        session = nil
    }

    private static func sampleBuffer(_ avcc: [UInt8], format: CMVideoFormatDescription) -> CMSampleBuffer? {
        var block: CMBlockBuffer?
        guard CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: avcc.count,
            blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0,
            dataLength: avcc.count, flags: kCMBlockBufferAssureMemoryNowFlag, blockBufferOut: &block
        ) == noErr, let block else { return nil }
        let copied = avcc.withUnsafeBytes { bytes -> OSStatus in
            guard let base = bytes.baseAddress else { return kCMBlockBufferBadPointerParameterErr }
            return CMBlockBufferReplaceDataBytes(
                with: base, blockBuffer: block, offsetIntoDestination: 0, dataLength: bytes.count)
        }
        guard copied == noErr else { return nil }
        var sample: CMSampleBuffer?
        var size = avcc.count
        CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault, dataBuffer: block, formatDescription: format,
            sampleCount: 1, sampleTimingEntryCount: 0, sampleTimingArray: nil,
            sampleSizeEntryCount: 1, sampleSizeArray: &size, sampleBufferOut: &sample)
        return sample
    }

    /// Byte ranges of NAL unit payloads (start codes excluded).
    static func nalUnits(_ buffer: UnsafeBufferPointer<UInt8>) -> [Range<Int>] {
        var starts: [(code: Int, payload: Int)] = []
        var i = 0
        let n = buffer.count
        while i + 3 <= n {
            if buffer[i] == 0, buffer[i + 1] == 0 {
                if buffer[i + 2] == 1 {
                    starts.append((i, i + 3))
                    i += 3
                    continue
                }
                if i + 4 <= n, buffer[i + 2] == 0, buffer[i + 3] == 1 {
                    starts.append((i, i + 4))
                    i += 4
                    continue
                }
            }
            i += 1
        }
        return starts.indices.map { k in
            starts[k].payload ..< (k + 1 < starts.count ? starts[k + 1].code : n)
        }
    }
}
