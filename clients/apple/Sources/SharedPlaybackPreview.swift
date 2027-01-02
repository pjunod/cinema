import SwiftUI

struct SharedPlaybackPreview: View {
    @EnvironmentObject private var model: AppModel
    let start: SharedTitleStart
    let server: String
    @Binding var offerOriginal: Bool
    let play: (SharedTitleStart) -> Void
    @State private var result: SharedPlayVerdict?
    @State private var checked: String?

    private var key: String {
        [start.reference.importId, start.reference.catalogueEpoch, start.reference.itemId, start.file?.id ?? "", model.playbackQuality.rawValue,
         String(describing: start.request), String(describing: model.hdrDisplayPeak)].joined(separator: "|")
    }


    var body: some View {
        SharedVerdictCard(verdict: checked == key ? result : nil) {
            guard checked == key, result?.canTryOriginal == true else { return }
            var original = start
            original.quality = .original
            play(original)
        }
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
                let response = try await client.decision(context: context, selection: start.request,
                                                         quality: model.playbackQuality, displayPeak: model.hdrDisplayPeak)
                try Task.checkCancellation()
                result = .make(response.decision, server: server)
            } catch {
                guard !Task.isCancelled else { return }
                let policy = SharedItems.shared.library(containing: start.reference)?.playbackLimits
                result = .failure((error as? APIError)?.refusalCode, server: server,
                                  policy: policy, originalHeight: file.height)
            }
        }
    }
}

struct SharedVerdictCard: View {
    let verdict: SharedPlayVerdict?
    let original: () -> Void
    private var tint: Color {
        if verdict?.refused == true { return StatusPalette.color(.danger) }
        if verdict?.canTryOriginal == true { return StatusPalette.color(.warn) }
        if verdict?.pill != nil, verdict?.reason != nil { return .blue }
        if verdict?.pill == "Fits your link" { return StatusPalette.color(.ok) }
        return Palette.muted
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let verdict {
                ViewThatFits(in: .horizontal) {
                    HStack { heading(verdict) }.fixedSize(horizontal: true, vertical: false)
                    VStack(alignment: .leading, spacing: 6) { heading(verdict) }
                }
                #if os(tvOS)
                if let reason = verdict.reason { Text(reason).font(.callout) }
                else if let route = verdict.route { Text(route).font(.callout) }
                #else
                if let route = verdict.route {
                    PlayerChromeFlow(spacing: 5, lineSpacing: 4) {
                        ForEach(Array((verdict.formatChips.isEmpty ? [route] : verdict.formatChips).enumerated()), id: \.offset) { _, part in
                            Text(part).font(.caption.weight(.semibold))
                                .padding(.vertical, 4).padding(.horizontal, 7)
                                .background(Palette.onBg.opacity(0.07), in: RoundedRectangle(cornerRadius: 5))
                        }
                    }
                }
                if let reason = verdict.reason { Text(reason).font(.callout) }
                if let rate = verdict.rate { Text(rate).font(.caption).foregroundStyle(Palette.muted) }
                #endif
                if verdict.canTryOriginal {
                    #if os(tvOS)
                    Button("Play original", action: original)
                        .accessibilityIdentifier("shared:original")
                        .remoteControl("shared:original", label: "Play original", activate: original)
                    #else
                    Button("Play the original anyway", action: original)
                        .accessibilityIdentifier("shared:original")
                        .buttonStyle(.bordered)
                        .remoteControl("shared:original", label: "Play the original anyway", activate: original)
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
        .background(tint.opacity(0.09), in: RoundedRectangle(cornerRadius: 12))
        .overlay(alignment: .leading) { Capsule().fill(tint).frame(width: 4) }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("shared:playback-preview")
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
