import SwiftUI

struct SharedPlaybackPreview: View {
    @EnvironmentObject private var model: AppModel
    let start: SharedTitleStart
    let server: String
    let policy: SharedPlaybackLimits?
    @Binding var offerOriginal: Bool
    let admission: (SharedTitleStart) -> RemoteNavigationCoordinator.Outcome?
    let prepare: (SharedTitleStart) -> Void
    let play: (SharedTitleStart) -> Void
    @State private var result: SharedPlayVerdict?
    @State private var checked: String?

    private var key: String {
        [start.reference.importId, start.reference.catalogueEpoch, start.reference.itemId, start.file?.id ?? "", (start.quality ?? model.playbackQuality).rawValue,
         String(describing: start.request), String(describing: model.hdrDisplayPeak)].joined(separator: "|")
    }

    private var original: SharedTitleStart {
        var selection = start
        selection.quality = .original
        return selection
    }

    private var available: Bool { checked == key && result?.canTryOriginal == true }

    var body: some View {
        SharedVerdictCard(verdict: checked == key ? result : nil, original: {
            if available { play(original) }
        }, admission: {
            available ? admission(original) : .staleContext
        }, prepare: {
            if available { prepare(original) }
        })
        .onChange(of: result) { _, value in offerOriginal = value?.canTryOriginal == true }
        .onDisappear { offerOriginal = false }
        .task(id: key) {
            checked = key
            result = nil
            offerOriginal = false
            guard let file = start.file, file.fileBase != nil else {
                result = .failure(nil, server: server)
                return
            }
            do {
                let client = try model.sharedDecisionClient()
                let context = try await model.sharedFileContext(start.reference, file.fileId)
                guard context.revision == file.revision, context.lifecycleGeneration == file.reference.lifecycleGeneration else {
                    throw APIError.badURL
                }
                try Task.checkCancellation()
                let preference = start.quality ?? model.playbackQuality
                let response = try await client.decision(context: context, selection: start.request,
                                                         quality: preference, displayPeak: model.hdrDisplayPeak)
                try Task.checkCancellation()
                result = .make(response.decision, server: server, quality: preference)
            } catch {
                guard !Task.isCancelled else { return }
                result = .failure((error as? APIError)?.refusalCode, server: server,
                                  policy: policy, originalHeight: file.height)
            }
        }
    }
}

struct SharedVerdictCard: View {
    let verdict: SharedPlayVerdict?
    let original: () -> Void
    let admission: () -> RemoteNavigationCoordinator.Outcome?
    let prepare: () -> Void
    private var tint: Color {
        if verdict?.refused == true { return StatusPalette.color(.danger) }
        if verdict?.canTryOriginal == true { return StatusPalette.color(.warn) }
        if verdict?.pill != nil, verdict?.reason != nil { return .blue }
        if verdict?.pill == "Fits your link" { return StatusPalette.color(.ok) }
        return Palette.muted
    }

    var body: some View {
        let card = RoundedRectangle(cornerRadius: 12)
        VStack(alignment: .leading, spacing: 8) {
            if let verdict {
                ViewThatFits(in: .horizontal) {
                    HStack { heading(verdict) }.fixedSize(horizontal: true, vertical: false)
                    VStack(alignment: .leading, spacing: 6) { heading(verdict) }
                }
                if let route = verdict.route {
                    #if os(tvOS)
                    Text(route).font(.footnote.weight(.semibold))
                    #else
                    PlayerChromeFlow(spacing: 5, lineSpacing: 4) {
                        ForEach(Array(verdict.formatChips.enumerated()), id: \.offset) { index, part in
                            chip(part, role: verdict.role(at: index))
                        }
                    }
                    if verdict.formatChips.isEmpty { Text(route).font(.callout) }
                    #endif
                }
                if let reason = verdict.reason { Text(reason).font(.callout) }
                if let rate = verdict.rate {
                    if let comparison = verdict.comparison {
                        meter(need: comparison.need, link: comparison.link)
                    }
                    Text(rate).font(.caption).foregroundStyle(Palette.muted)
                }
                if verdict.canTryOriginal {
                    #if os(tvOS)
                    Button("Play original", action: original)
                        .accessibilityIdentifier("shared:original")
                        .remoteControl("shared:original", label: "Play original", admission: admission, activate: prepare)
                    #else
                    Button("Play the original anyway", action: original)
                        .accessibilityIdentifier("shared:original")
                        .buttonStyle(.bordered)
                        .remoteControl("shared:original", label: "Play the original anyway", admission: admission, activate: prepare)
                    #endif
                    Text("The original may buffer.").font(.caption)
                }
            } else {
                HStack { ProgressView(); Text("Checking how this will play…") }
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .foregroundStyle(Palette.onBg)
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(tint.opacity(0.09), in: card)
        #if os(tvOS)
        // The TV title can extend across both light and dark hero artwork.
        .background(Palette.surface, in: card)
        #endif
        .overlay(alignment: .leading) { Capsule().fill(tint).frame(width: 4) }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("shared:playback-preview")
    }

    @ViewBuilder private func chip(_ label: String, role: SharedPlayVerdict.ChipRole) -> some View {
        let color: Color = switch role {
        case .resolution: .blue
        case .dynamicRange: label == "Dolby Vision" ? .purple : .teal
        case .bitrate: Palette.onBg
        default: Palette.muted
        }
        if role == .arrow || role == .method {
            Text(label).font(.caption.bold()).foregroundStyle(Palette.muted)
        } else {
            Text(label).font(.caption.weight(.semibold))
                .strikethrough(role == .replaced)
                .foregroundStyle(color)
                .padding(.vertical, 4).padding(.horizontal, 7)
                .background(color.opacity(0.11), in: RoundedRectangle(cornerRadius: 5))
        }
    }

    private func meter(need: UInt32, link: UInt32) -> some View {
        GeometryReader { geometry in
            let scale = CGFloat(max(need, link)) * 1.2
            let width = geometry.size.width
            ZStack(alignment: .leading) {
                Capsule().fill(Palette.onBg.opacity(0.13))
                Capsule().fill(StatusPalette.color(need > link ? .warn : .ok))
                    .frame(width: width * CGFloat(need) / scale)
                Rectangle().fill(Palette.onBg).frame(width: 2)
                    .offset(x: width * CGFloat(link) / scale)
            }
        }
        .frame(height: 8)
        .accessibilityHidden(true)
    }

    @ViewBuilder private func heading(_ answer: SharedPlayVerdict) -> some View {
        Text(answer.title).font(.headline)
        if let pill = answer.pill {
            Text(pill).font(.caption.bold()).foregroundStyle(tint)
                .padding(.horizontal, 10).padding(.vertical, 5).background(tint.opacity(0.15), in: Capsule())
        }
    }
}

struct SharedGridBadge: View {
    let label: String
    var body: some View {
        Text(label).font(.caption.bold()).foregroundStyle(.white)
            .padding(.vertical, 4).padding(.horizontal, 7)
            .background(.black.opacity(0.78), in: RoundedRectangle(cornerRadius: 6))
            .padding(7)
    }
}
