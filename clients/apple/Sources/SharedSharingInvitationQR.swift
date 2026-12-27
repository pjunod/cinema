import SwiftUI
import CoreImage.CIFilterBuiltins
import ImageIO
import UniformTypeIdentifiers
#if os(iOS)
import CoreTransferable
import AVFoundation
#endif

/// QR transport contains the exact invitation, with no URL or network lookup.
enum SharedSharingInvitationQR {
    // Version 40, byte mode. An invitation for four serving nodes needs L correction; smaller ones keep M.
    static let mediumQRBytes = 2_331
    static let maximumQRBytes = 2_953
    static let maximumImageBytes = 10 * 1_024 * 1_024

    static func invitation(_ text: String) throws -> String {
        let value = text
        let combined = value.hasPrefix("cinema-connect-v1:")
        let suffix = value.utf8.dropFirst(combined ? 18 : 16)
        guard (combined || value.hasPrefix("cinema-share-v1:")), value.utf8.count <= (combined ? 15_018 : 10_939), !suffix.isEmpty,
              suffix.allSatisfy({ byte in byte == 45 || byte == 95 || (48...57).contains(byte) || (65...90).contains(byte) || (97...122).contains(byte) }) else {
            throw SharedSharingManagementError.invalid("That QR code does not contain a Cinema sharing invitation.")
        }
        return value
    }

    private static let compactPrefix = "cinema-connect-qr1:"

    /// The invitation text for a scanned payload. The QR-only compact form carries the JSON inside a
    /// `cinema-connect-v1` text without its two base64 layers: prefix, invitation JSON, newline, network JSON,
    /// in printable ASCII. A scan restores the v1 text; the v1 checks here and on the server stay the authority.
    static func scanned(_ payload: String) throws -> String {
        if payload.hasPrefix(packedPrefix) { return try unpacked(payload) }
        guard payload.hasPrefix(compactPrefix) else { return try invitation(payload) }
        let refused = SharedSharingManagementError.invalid("That QR code does not contain a Cinema sharing invitation.")
        guard payload.utf8.count <= maximumQRBytes else { throw refused }
        let parts = payload.utf8.dropFirst(compactPrefix.utf8.count).split(separator: 10, omittingEmptySubsequences: false)
        guard parts.count == 2, parts.allSatisfy({ $0.allSatisfy((32...126).contains) }),
              parts[0].starts(with: "{".utf8), parts[0].suffix(1).elementsEqual("}".utf8),
              parts[1].starts(with: "[{".utf8), parts[1].suffix(2).elementsEqual("}]".utf8) else { throw refused }
        func encode(_ data: Data) -> String {
            data.base64EncodedString().replacingOccurrences(of: "+", with: "-")
                .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
        }
        let wire = Data("{\"version\":1,\"invitation\":\"cinema-share-v1:\(encode(Data(parts[0])))\",\"network\":".utf8)
            + Data(parts[1]) + Data("}".utf8)
        return try invitation("cinema-connect-v1:" + encode(wire))
    }

    static let packedPrefix = "CINEMA2:"
    /// Version 40 at medium correction, in the character mode the packed text uses.
    private static let packedQRCharacters = 3_391

    /// The packed form a server sends as `invitation_qr`: base32 of the invitation's own values, laid out as in
    /// `crates/plurx-core/src/sharing_invitation_pack.rs`. A scan restores the v1 text, which the server then checks.
    private static func unpacked(_ payload: String) throws -> String {
        let refused = SharedSharingManagementError.invalid("That QR code does not contain a Cinema sharing invitation.")
        let base32 = Array("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".utf8)
        let base64 = Array("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_".utf8)
        func regroup(_ input: [UInt8], _ from: Int, _ to: Int, fill: Bool) -> [UInt8] {
            var out: [UInt8] = [], held = 0, bits = 0
            for value in input {
                held = held << from | Int(value); bits += from
                while bits >= to { bits -= to; out.append(UInt8(held >> bits & (1 << to - 1))) }
                held &= 1 << bits - 1
            }
            if fill, bits > 0 { out.append(UInt8(held << (to - bits) & (1 << to - 1))) }
            return out
        }
        let body = Array(payload.utf8.dropFirst(packedPrefix.utf8.count))
        guard payload.utf8.count <= 4_296 else { throw refused }
        let symbols = try body.map { byte -> UInt8 in
            guard let index = base32.firstIndex(of: byte) else { throw refused }
            return UInt8(index)
        }
        let bytes = regroup(symbols, 5, 8, fill: false)
        guard regroup(bytes, 8, 5, fill: true) == symbols else { throw refused }
        var rest = bytes[...]
        func take(_ count: Int) throws -> [UInt8] {
            guard rest.count >= count else { throw refused }
            defer { rest = rest.dropFirst(count) }
            return Array(rest.prefix(count))
        }
        func byte() throws -> Int { Int(try take(1)[0]) }
        func string() throws -> String {
            let bytes = try take(byte())
            // A C string would end at an embedded NUL instead of refusing it.
            guard !bytes.contains(0), let value = String(validatingUTF8: bytes.map { CChar(bitPattern: $0) } + [0]),
                  value.unicodeScalars.allSatisfy({ $0.properties.generalCategory != .control }) else { throw refused }
            return value
        }
        func hex(_ value: [UInt8]) -> String { value.map { String(format: "%02x", $0) }.joined() }
        func uuid() throws -> String {
            let value = try take(16)
            return [value[0..<4], value[4..<6], value[6..<8], value[8..<10], value[10..<16]].map { hex(Array($0)) }.joined(separator: "-")
        }
        func encode(_ data: Data) -> String {
            data.base64EncodedString().replacingOccurrences(of: "+", with: "-")
                .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
        }
        func quoted(_ value: String) -> String {
            // By scalar: string replacement skips a quote that a combining mark follows.
            value.unicodeScalars.reduce(into: "\"") { out, scalar in
                if scalar == "\"" || scalar == "\\" { out.unicodeScalars.append("\\") }
                out.unicodeScalars.append(scalar)
            } + "\""
        }
        let server = try uuid(), epoch = try uuid(), id = try uuid(), secret = encode(Data(try take(32)))
        let expiry = try take(6).reduce(0) { $0 << 8 | Int64($1) }
        let name = try string(), end = try string(), count = try byte()
        guard (1...4).contains(count) else { throw refused }
        var endpoints: [String] = [], network: [String] = []
        for _ in 0..<count {
            let flags = try byte()
            guard flags <= 7 else { throw refused }
            let ipv4 = try take(4).map(String.init).joined(separator: ".")
            var ipv6 = "null"
            if flags & 1 != 0 {
                let value = [0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0] + (try take(10))
                ipv6 = quoted(stride(from: 0, to: 16, by: 2).map { String(Int(value[$0]) << 8 | Int(value[$0 + 1]), radix: 16) }.joined(separator: ":"))
            }
            let port = flags & 2 != 0 ? try byte() << 8 | byte() : 32_443
            let pin = hex(try take(32)), host = quoted(try string() + end)
            endpoints.append("{\"ipv4\":\"\(ipv4)\",\"ipv6\":\(ipv6),\"ts_fqdn\":\(host),\"port\":\(port),\"spki_sha256\":\"\(pin)\"}")
            if flags & 4 != 0 {
                let length = try byte()
                let code = regroup(try take((length * 6 + 7) / 8), 8, 6, fill: false).prefix(length).map { base64[Int($0)] }
                network.append("{\"ts_fqdn\":\(host),\"invite_url\":\"https://login.tailscale.com/admin/invite/\(String(decoding: code, as: UTF8.self))\"}")
            }
        }
        guard rest.isEmpty else { throw refused }
        let inner = "{\"version\":1,\"server_id\":\"\(server)\",\"catalogue_epoch\":\"\(epoch)\",\"name\":\(quoted(name)),\"endpoints\":[\(endpoints.joined(separator: ","))],\"invitation_id\":\"\(id)\",\"secret\":\"\(secret)\",\"expires_at_ms\":\(expiry)}"
        let text = "cinema-share-v1:" + encode(Data(inner.utf8))
        guard !network.isEmpty else { return try invitation(text) }
        return try invitation("cinema-connect-v1:" + encode(Data("{\"version\":1,\"invitation\":\"\(text)\",\"network\":[\(network.joined(separator: ","))]}".utf8)))
    }

    /// The width of the square the Cinema icon covers, in modules: a fifth of the code, and odd to sit on its center.
    static func iconModules(_ size: Int) -> Int { size / 10 * 2 + 1 }

    /// `docs/brand/icon-master.svg`, drawn on its own rounded field with a white edge.
    private static func drawIcon(_ context: CGContext, in square: CGRect) {
        context.setFillColor(gray: 1, alpha: 1); context.fill(square)
        let unit = square.width * 0.88 / 1_024
        context.translateBy(x: square.minX + square.width * 0.06, y: square.minY + square.width * 0.06)
        context.scaleBy(x: unit, y: unit)
        context.setFillColor(red: 10 / 255, green: 10 / 255, blue: 12 / 255, alpha: 1)
        context.addPath(CGPath(roundedRect: CGRect(x: 0, y: 0, width: 1_024, height: 1_024), cornerWidth: 205, cornerHeight: 205, transform: nil))
        context.fillPath()
        context.setLineCap(.round)
        context.setStrokeColor(red: 237 / 255, green: 237 / 255, blue: 239 / 255, alpha: 1); context.setLineWidth(110)
        context.addArc(center: CGPoint(x: 512, y: 512), radius: 250, startAngle: .pi / 4, endAngle: -.pi / 4, clockwise: false)
        context.strokePath()
        context.setStrokeColor(red: 229 / 255, green: 72 / 255, blue: 77 / 255, alpha: 1); context.setLineWidth(48)
        context.move(to: CGPoint(x: 445, y: 650)); context.addLine(to: CGPoint(x: 545, y: 650)); context.strokePath()
    }

    /// The code for invitation text, or for the packed text a server sends with it, which carries the Cinema icon.
    static func image(for invitation: String) -> UIImage? {
        let packed = invitation.hasPrefix(packedPrefix)
        guard packed ? (try? scanned(invitation)) != nil : (try? self.invitation(invitation)) == invitation,
              invitation.utf8.count <= (packed ? packedQRCharacters : maximumQRBytes) else { return nil }
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(invitation.utf8)
        filter.correctionLevel = !packed && invitation.utf8.count > mediumQRBytes ? "L" : "M"
        guard let output = filter.outputImage,
              let code = CIContext().createCGImage(output, from: output.extent) else { return nil }
        // Preserve integer modules and a four-module white quiet zone in saved images.
        let scale = packed ? 12 : 6
        let side = CGFloat((code.width + 8) * scale)
        let format = UIGraphicsImageRendererFormat(); format.scale = 1; format.opaque = true
        return UIGraphicsImageRenderer(size: CGSize(width: side, height: side), format: format).image { context in
            UIColor.white.setFill(); context.fill(CGRect(x: 0, y: 0, width: side, height: side))
            context.cgContext.interpolationQuality = .none
            UIImage(cgImage: code).draw(in: CGRect(x: 4 * scale, y: 4 * scale, width: code.width * scale, height: code.height * scale))
            // Core Image adds a one-module border of its own.
            if packed {
                let icon = CGFloat(iconModules(code.width - 2) * scale)
                drawIcon(context.cgContext, in: CGRect(x: (side - icon) / 2, y: (side - icon) / 2, width: icon, height: icon))
            }
        }
    }

    static func decode(_ data: Data) throws -> String {
        guard !data.isEmpty, data.count <= maximumImageBytes,
              let source = CGImageSourceCreateWithData(data as CFData, nil),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: 4_096,
                kCGImageSourceShouldCacheImmediately: true
              ] as CFDictionary) else {
            throw SharedSharingManagementError.invalid("Choose a QR image smaller than 10 MiB.")
        }
        guard let detector = CIDetector(ofType: CIDetectorTypeQRCode,
                                        context: CIContext(options: [.useSoftwareRenderer: true]),
                                        options: [CIDetectorAccuracy: CIDetectorAccuracyHigh]) else {
            throw SharedSharingManagementError.invalid("QR image decoding is unavailable on this device. Use invitation text instead.")
        }
        let payloads = Set(detector.features(in: CIImage(cgImage: image)).compactMap { ($0 as? CIQRCodeFeature)?.messageString })
        guard payloads.count == 1, let payload = payloads.first else {
            throw SharedSharingManagementError.invalid("Choose an image containing one sharing invitation QR code.")
        }
        return try scanned(payload)
    }

    static func read(_ url: URL) throws -> String {
        let access = url.startAccessingSecurityScopedResource()
        defer { if access { url.stopAccessingSecurityScopedResource() } }
        let file = try FileHandle(forReadingFrom: url); defer { try? file.close() }
        let data = try file.read(upToCount: maximumImageBytes + 1) ?? Data()
        return try decode(data)
    }
}

#if os(iOS)
@MainActor
enum SharedSharingQRCameraPermission {
    enum Outcome: Equatable { case ready, denied, unavailable }

    /// Availability includes camera permission; request first-use access before consulting it.
    /// Both permission outcomes must be discarded if the initiating draft/request changed.
    static func prepare(status: AVAuthorizationStatus = AVCaptureDevice.authorizationStatus(for: .video),
                        request: () async -> Bool = { await AVCaptureDevice.requestAccess(for: .video) },
                        isCurrent: () -> Bool, available: () -> Bool) async -> Outcome? {
        guard isCurrent() else { return nil }
        let allowed: Bool
        switch status {
        case .notDetermined: allowed = await request()
        case .authorized: allowed = true
        default: allowed = false
        }
        guard isCurrent() else { return nil }
        guard allowed else { return .denied }
        return available() ? .ready : .unavailable
    }
}

struct SharedSharingQRDocument: FileDocument {
    static var readableContentTypes: [UTType] { [.png] }
    let png: Data
    init(png: Data) { self.png = png }
    init(configuration: ReadConfiguration) throws { png = configuration.file.regularFileContents ?? Data() }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper { FileWrapper(regularFileWithContents: png) }
}

struct SharedSharingQRShare: Transferable {
    let png: Data
    static var transferRepresentation: some TransferRepresentation {
        DataRepresentation(exportedContentType: .png) { $0.png }
            .suggestedFileName("Cinema-sharing-invitation.png")
    }
}
#endif
