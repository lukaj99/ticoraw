import Foundation
import TicorawFFI

public enum TicorawError: Error, LocalizedError {
    case status(Int32, String)

    public var errorDescription: String? {
        switch self {
        case let .status(code, message):
            return "ticoraw error \(code): \(message)"
        }
    }
}

public struct ExtractedPreview: Sendable {
    public let jpeg: Data
    public let width: Int
    public let height: Int
    public let isSRGB: Bool
}

public enum Ticoraw {
    /// Extracts a JPEG preview from a Nikon HE/HE* NEF.
    ///
    /// On SDR frames with an embedded JPEG preview, this returns the camera JPEG without
    /// decoding the TicoRAW pixels. On HLG frames, it decodes and renders a half-size sRGB JPEG.
    /// Ideal for `QLThumbnailProvider` and `QLPreviewProvider` extensions.
    public static func extractPreview(nef: Data) throws -> ExtractedPreview {
        var buf: OpaquePointer?
        var width: Int = 0
        var height: Int = 0
        var isSRGB: UInt32 = 1

        let status = nef.withUnsafeBytes { rawBuf -> TrStatus in
            let ptr = rawBuf.bindMemory(to: UInt8.self).baseAddress
            return tr_extract_preview(ptr, nef.count, &buf, &width, &height, &isSRGB)
        }
        defer { tr_buffer_free(buf) }
        guard status == TR_STATUS_OK, let outBuf = buf else {
            throw TicorawError.status(status, String(cString: tr_last_error_message()))
        }
        let dataPtr = tr_buffer_data(outBuf)
        let dataLen = tr_buffer_len(outBuf)
        let jpeg = dataPtr.map { Data(bytes: $0, count: dataLen) } ?? Data()
        return ExtractedPreview(jpeg: jpeg, width: width, height: height, isSRGB: isSRGB != 0)
    }

    /// Converts a Nikon HE/HE* NEF to a complete DNG in memory, ready to pass to
    /// `CIRAWFilter(imageData:)` (Apple RAW 9), ImageIO, or Apple Photos import.
    public static func bridgeToDng(
        nef: Data,
        originalFileName: String? = nil,
        uncompressed: Bool = false
    ) throws -> Data {
        var buf: OpaquePointer?
        let status: TrStatus = nef.withUnsafeBytes { rawBuf in
            let ptr = rawBuf.bindMemory(to: UInt8.self).baseAddress
            var opts = TrDngOptions()
            opts.struct_size = UInt32(MemoryLayout<TrDngOptions>.size)
            opts.compression = uncompressed ? TR_COMPRESSION_UNCOMPRESSED : TR_COMPRESSION_LOSSLESS_JPEG
            opts.preview = TR_PREVIEW_AUTO
            if let name = originalFileName {
                return name.withCString { cName in
                    opts.original_raw_file_name = cName
                    return tr_nef_to_dng(ptr, nef.count, &opts, &buf)
                }
            }
            return tr_nef_to_dng(ptr, nef.count, &opts, &buf)
        }
        defer { tr_buffer_free(buf) }
        guard status == TR_STATUS_OK, let outBuf = buf else {
            throw TicorawError.status(status, String(cString: tr_last_error_message()))
        }
        let dataPtr = tr_buffer_data(outBuf)
        let dataLen = tr_buffer_len(outBuf)
        return dataPtr.map { Data(bytes: $0, count: dataLen) } ?? Data()
    }
}
