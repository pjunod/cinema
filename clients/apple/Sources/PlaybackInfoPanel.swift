import SwiftUI

/// A player observation keeps its value, provenance and explanation together.
/// Finite and live players adapt their existing telemetry into this presentation.
struct PlaybackInfoFact: Identifiable {
    let id: String
    let label: String
    let value: String
    var note: String? = nil
    var group: String = "Picture & sound"
    /// The reading levels this row belongs to, from the field contract. A row
    /// outside the contract appears on every level of the list.
    var modes: Set<PlaybackStatsMode> = [.standard, .details, .debug]
    /// Neutral secondary lines, each shown on its own line under the value
    /// (the Dolby Vision enhancement row's per-enhancement explanations).
    var lines: [String] = []
}

struct PlaybackInfoPanel: View {
    static let compactFields: [(id: String, label: String)] = [
        ("decode_resolution", "Player display size"),
        ("stream_frame", "Stream frame"),
        ("player_state", "Player state"),
        ("client_loaded", "Buffered on device"),
    ]
    let title: String
    let facts: [PlaybackInfoFact]
    @Binding var mode: PlaybackStatsMode
    var isLive = false
    let onClose: () -> Void
    @State private var expanded: Set<String> = ["Picture & sound"]
    #if os(tvOS)
    @FocusState private var closeFocused: Bool
    private let bodySize: CGFloat = 22
    private let labelSize: CGFloat = 18
    private let pictureSize: CGFloat = 48
    #else
    private let bodySize: CGFloat = 16
    private let labelSize: CGFloat = 13
    private let pictureSize: CGFloat = 36
    #endif
    private let groups = ["Picture & sound", "Buffer & delivery", "Live stream & reception", "Server work", "Session & history"]
    private let muted = Color.white.opacity(0.7)

    private func fact(_ id: String) -> PlaybackInfoFact? { facts.first { $0.id == id } }
    private func value(_ id: String) -> String { fact(id)?.value ?? "Not reported" }
    private var reason: String {
        if let reason = fact("reason") { return reason.value }
        let method = value("method").lowercased()
        if method.contains("cache") { return "Playing a prepared copy. Original and player picture sizes are reported separately." }
        if method.contains("direct") { return "Original media is delivered without server conversion." }
        if method.contains("remux") { return "Media is repackaged for this player; video is not re-encoded." }
        return "The server selected this delivery method. No further reason was reported."
    }

    var body: some View {
        Group {
            if mode == .mini { compactBody } else { expandedBody }
        }
        .font(.system(size: bodySize))
        .foregroundStyle(.white)
        .background(Palette.playerChrome.opacity(0.97), in: RoundedRectangle(cornerRadius: 20))
        .overlay(RoundedRectangle(cornerRadius: 20).stroke(.white.opacity(0.15)))
        .clipShape(RoundedRectangle(cornerRadius: 20))
        .buttonStyle(PlaybackInfoButtonStyle())
        #if os(tvOS)
        .onAppear { Task { @MainActor in await Task.yield(); closeFocused = true } }
        #endif
    }

    private var compactBody: some View {
        HStack(alignment: .top, spacing: 12) {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 140), spacing: 16, alignment: .topLeading)], alignment: .leading, spacing: 12) {
                ForEach(Self.compactFields.indices, id: \.self) { index in
                    let field = Self.compactFields[index]
                    summary(field.label, value(field.id), note: fact(field.id)?.note, size: bodySize + 1)
                }
            }
            VStack(spacing: 4) {
                Button { mode = .standard } label: {
                    Image(systemName: "arrow.up.left.and.arrow.down.right").frame(minWidth: 44, minHeight: 44)
                }.accessibilityLabel("Expand playback info")
                closeButton
            }
        }.padding(16)
    }

    private var expandedBody: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 5) {
                    Text("Playback info").font(.system(size: bodySize + 6, weight: .semibold))
                    Text(title).font(.system(size: labelSize)).foregroundStyle(muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
                Button { mode = mode == .mini ? .standard : .mini } label: {
                    Image(systemName: mode == .mini ? "arrow.up.left.and.arrow.down.right" : "minus")
                        .frame(minWidth: 44, minHeight: 44)
                }.accessibilityLabel(mode == .mini ? "Expand playback info" : "Compact playback info")
                closeButton
            }.padding(20)
            if mode != .mini {
                ViewThatFits(in: .horizontal) {
                    tabs(horizontal: true)
                    tabs(horizontal: false)
                }.padding(.horizontal, 16).padding(.bottom, 12)
                Divider().overlay(.white.opacity(0.12))
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    if mode == .standard {
                        overview
                    } else {
                        Text("Source, stream and player observations are separate. Unavailable is not zero.")
                            .font(.system(size: labelSize)).foregroundStyle(muted)
                        ForEach(groups, id: \.self) { group in
                            let rows = Self.ledgerRows(facts, group: group, mode: mode)
                            if !rows.isEmpty { disclosure(group, rows: rows) }
                        }
                    }
                }.padding(20)
            }
        }
    }

    /// One group of the list at one reading level. Membership is the row's own:
    /// a field absent from Overview can still belong to Details.
    static func ledgerRows(_ facts: [PlaybackInfoFact], group: String,
                           mode: PlaybackStatsMode) -> [PlaybackInfoFact] {
        facts.filter { $0.group == group && $0.modes.contains(mode) }
    }

    private var closeButton: some View {
        Button(action: onClose) {
            Image(systemName: "xmark").frame(minWidth: 44, minHeight: 44)
        }
        .accessibilityLabel("Close playback info")
        #if os(tvOS)
        .focused($closeFocused)
        #endif
    }

    private func tabs(horizontal: Bool) -> some View {
        let layout = horizontal ? AnyLayout(HStackLayout(spacing: 6)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 6))
        return layout {
            ForEach([PlaybackStatsMode.standard, .details, .debug]) { candidate in
                Button { mode = candidate } label: {
                    Text(candidate.label)
                        .font(.system(size: labelSize + 1, weight: .semibold))
                        .padding(.horizontal, 12).frame(minHeight: 44)
                        .foregroundStyle(mode == candidate ? Palette.accent : muted)
                        .background(mode == candidate ? Palette.accent.opacity(0.16) : .clear, in: RoundedRectangle(cornerRadius: 9))
                }
                .accessibilityAddTraits(mode == candidate ? .isSelected : [])
            }
        }
    }

    private var overview: some View {
        VStack(alignment: .leading, spacing: 20) {
            Text(value("player_state") + (isLive ? " · Live TV" : ""))
                .font(.system(size: bodySize, weight: .semibold)).foregroundStyle(Palette.accent)
            adaptiveFacts {
                summary("Source frame", value("source_resolution"), note: fact("source_resolution")?.note, size: pictureSize)
                summary("Stream frame", value("stream_frame"), note: fact("stream_frame")?.note, size: pictureSize)
            }
            summary("Player display size", value("decode_resolution"), note: fact("decode_resolution")?.note)
            if let comparison = fact("frame_comparison"), comparison.value != "Unavailable" {
                summary("Frame comparison", comparison.value)
            }
            VStack(alignment: .leading, spacing: 6) {
                Text(value("method")).fontWeight(.semibold)
                Text(reason).font(.system(size: labelSize + 1)).foregroundStyle(muted)
            }.frame(maxWidth: .infinity, alignment: .leading).padding(16)
                .background(.white.opacity(0.055), in: RoundedRectangle(cornerRadius: 10))
            adaptiveFacts {
                VStack(alignment: .leading, spacing: 12) {
                    summary("Stream audio track", value("decode_audio"), note: "Track metadata, not the device output.")
                    if let delivered = fact("delivered_audio") {
                        summary("Delivered audio", delivered.value, note: delivered.note)
                    }
                    if let device = fact("device_audio") {
                        summary("Device audio output", device.value, note: device.note)
                    }
                    if fact("decode_audio") == nil, let original = fact("source_audio") {
                        summary("Original audio track", original.value)
                    }
                }
                summary("Subtitles", value("subtitles"), note: fact("subtitles")?.note)
            }
            Divider().overlay(.white.opacity(0.12))
            adaptiveFacts {
                summary("Buffered on this device", value("client_loaded"), note: "Contiguous media loaded ahead of your position.")
                summary(isLive ? "Behind stream live edge" : "Buffering interruptions", value(isLive ? "live_edge" : "stalls"), note: isLive ? "Behind the latest available media; not broadcast delay." : "Player-reported interruptions; intentional pauses excluded.")
            }
            if isLive { summary("Tuner reception", value("reception")) }
        }
    }

    private func adaptiveFacts<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        // A phone stacks; tablet and TV keep a clear source/player comparison.
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 250), spacing: 24, alignment: .topLeading)], alignment: .leading, spacing: 18, content: content)
    }

    private func summary(_ label: String, _ text: String, note: String? = nil, size: CGFloat? = nil) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label).font(.system(size: labelSize)).foregroundStyle(muted)
            Text(text).font(.system(size: size ?? bodySize + 3, weight: .semibold)).monospacedDigit()
            if let note, !note.isEmpty { Text(note).font(.system(size: labelSize)).foregroundStyle(muted) }
        }.frame(maxWidth: .infinity, alignment: .leading).fixedSize(horizontal: false, vertical: true)
            .accessibilityElement(children: .combine)
            #if os(tvOS)
            .focusable()
            #endif
    }

    private func disclosure(_ title: String, rows: [PlaybackInfoFact]) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                if expanded.contains(title) { expanded.remove(title) } else { expanded.insert(title) }
            } label: {
                HStack {
                    Text(title).fontWeight(.semibold)
                    Spacer()
                    Image(systemName: expanded.contains(title) ? "chevron.up" : "chevron.down")
                }.frame(minHeight: 48)
            }.accessibilityValue(expanded.contains(title) ? "Expanded" : "Collapsed")
            if expanded.contains(title) {
                ForEach(rows) { row in
                    VStack(alignment: .leading, spacing: 8) {
                        Divider().overlay(.white.opacity(0.12))
                        ViewThatFits(in: .horizontal) {
                            HStack(alignment: .top, spacing: 24) {
                                Text(row.label).foregroundStyle(muted)
                                Spacer(minLength: 16)
                                Text(row.value).monospacedDigit().multilineTextAlignment(.trailing)
                            }
                            VStack(alignment: .leading, spacing: 4) {
                                Text(row.label).foregroundStyle(muted)
                                Text(row.value).monospacedDigit()
                            }
                        }
                        ForEach(Array(row.lines.enumerated()), id: \.offset) { _, line in
                            Text(line).font(.system(size: labelSize)).foregroundStyle(muted)
                        }
                        if let note = row.note, !note.isEmpty {
                            Text(note).font(.system(size: labelSize)).foregroundStyle(muted)
                        }
                    }.padding(.vertical, 10).fixedSize(horizontal: false, vertical: true)
                        .accessibilityElement(children: .combine)
                        #if os(tvOS)
                        .focusable()
                        #endif
                }
            }
        }
    }
}

func playbackInfoGroup(_ section: String) -> String {
    switch section {
    case "SOURCE", "NOW DECODING": return "Picture & sound"
    case "BUFFERING / DELIVERY", "NETWORK": return "Buffer & delivery"
    case "SERVER": return "Server work"
    default: return "Session & history"
    }
}

func playbackInfoExplanation(_ id: String) -> String? {
    switch id {
    case "dv_refit": return "Held-out squared code error removed by the served mapping, relative to identity curves. A display may ignore this mapping."
    case "decode_resolution": return "Player presentation dimensions; not encoded frame dimensions."
    case "source_resolution": return "Source frame metadata or probe."
    case "stream_frame": return "Planned output or eligible stream sample; see provenance."
    case "decode_audio": return "Selected stream track; not the device's audio output."
    case "device_audio": return "The platform's current audio route: port, channels, and Spatial only when the route reports it."
    case "client_loaded": return "Contiguous media loaded ahead on this device."
    case "server_ready": return "Complete media ahead on the server; separate from the device buffer."
    case "delivery_rate": return "Server-completed responses; not confirmed client receipt."
    case "observed_rate": return "Player measurement during transfers; bursty by design."
    case "stream_rate": return "Stream bitrate; not connection speed."
    case "delivered": return "Server-completed response bytes, not proof of playback."
    case "stalls": return "Player interruptions for this playback; intentional pauses excluded."
    case "status": return "Server work state; separate from whether the picture is playing."
    case "status_age": return "Age of the latest server status response."
    case "http_wait": return "Server responses waiting for publication; not player stalls."
    case "production_actual": return "Encoder progress ahead of demand; not loaded video."
    case "production_target": return "Pacing policy, not a measurement."
    default: return nil
    }
}

func playbackInfoResolution(_ size: CGSize?) -> String {
    guard let size, size.width.isFinite, size.height.isFinite,
          size.width > 0, size.height > 0 else { return "Not reported" }
    return "\(Int(size.width))×\(Int(size.height))"
}

private struct PlaybackInfoButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        StyledLabel(configuration: configuration)
    }
    private struct StyledLabel: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var focused
        var body: some View {
            configuration.label
                .foregroundStyle(.white)
                .background(.white.opacity(focused || configuration.isPressed ? 0.12 : 0), in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).stroke(focused ? Palette.accent : .clear, lineWidth: 3))
                .remoteNativeFocus(focused)
        }
    }
}
