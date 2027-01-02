#if os(iOS)
import SwiftUI

// The top of Encore's Home on iPhone and iPad: the title in progress, with one
// Resume. The rows under it are Home's own.

/// A phone's first line: the name and the profile button. On iPad the top pill
/// stands here instead.
struct EncorePhoneHomeHeader: View {
    @Environment(\.shelfStyle) private var style
    let customize: () -> Void
    var body: some View {
        if !style.wide {
            HStack(spacing: 9) {
                Circle().fill(Palette.accentFill).frame(width: 11, height: 11).accessibilityHidden(true)
                Text("cinema").font(.title2.bold()).foregroundStyle(Palette.onBg)
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                CustomizeHomeButton(action: customize)
                PhoneGearMenu()
            }
            .frame(minHeight: 44)
            .pageMargin()
            .padding(.vertical, 6)
        }
    }
}

struct EncoreHomeFeature: View {
    @Environment(\.shelfStyle) private var style
    let feature: TvTheaterFeature
    @ObservedObject var presentation: HomeFeaturePresentation
    /// The room above the page that artwork may fill.
    let safeTop: CGFloat
    let pageHeight: CGFloat

    var body: some View {
        if style.wide { EncorePadFeature(feature: feature, presentation: presentation, safeTop: safeTop, pageHeight: pageHeight) }
        else { EncorePhoneFeature(feature: feature, presentation: presentation) }
    }
}

private struct EncoreFeaturePlay: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let item: Item
    @ObservedObject var presentation: HomeFeaturePresentation
    var fills = true

    private var title: String { item.resumeMs > 0 ? "Resume" : "Play" }
    private func play() {
        if item.isShared { navigation.requestPlayback(item) }
        else { presentation.requestPlay(item.id, capabilities: nil) }
    }

    var body: some View {
        Button(action: play) { EncorePlayLabel(text: title, loading: presentation.requestedItemID == item.id).frame(minWidth: fills ? 0 : 156) }
            .buttonStyle(EncoreButtonStyle(primary: true, fills: fills))
            .disabled(presentation.requestedItemID != nil && presentation.requestedItemID != item.id)
            .accessibilityLabel("\(title) \(EncoreTitleFacts.heading(item))")
            .accessibilityIdentifier("theater-play")
            .remoteControl("home-feature:play", label: title, activate: play)
    }
}

// MARK: - iPhone

private struct EncorePhoneFeature: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let feature: TvTheaterFeature
    @ObservedObject var presentation: HomeFeaturePresentation

    @Environment(\.verticalSizeClass) private var height
    /// A phone on its side: the artwork lies behind the whole card, so that
    /// Resume is still on the first screen.
    private var short: Bool { height == .compact }
    private var item: Item { feature.item }
    private var line: String {
        let left = EncoreTitleFacts.timeLeft(item)
        return [left == nil ? EncoreTitleFacts.episodeLine(item) : EncoreTitleFacts.episodeCode(item),
                left ?? (item.kind == "episode" ? nil : EncoreTitleFacts.caption(item))]
            .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Spacer(minLength: short ? 0 : 96)
            Text(feature.eyebrow.uppercased())
                .font(.caption.bold()).tracking(1.2)
                .foregroundStyle(Palette.muted)
            Text(EncoreTitleFacts.heading(item))
                .font(.title.bold())
                .foregroundStyle(Palette.onBg)
                .lineLimit(2)
                .padding(.top, 2)
            if !line.isEmpty {
                Text(line).font(.subheadline).foregroundStyle(Palette.onBg).lineLimit(2).padding(.top, 1)
            }
            if let shared = item.shared { EncoreFrom(serverName: shared.serverName).padding(.top, 4) }
            if EncoreTitleFacts.timeLeft(item) != nil {
                EncoreProgressBar(fraction: progressFraction(item.watch, runtimeMs: item.runtimeMs)).padding(.top, 10)
            }
            EncoreFeaturePlay(item: item, presentation: presentation).padding(.top, 12)
        }
        .fixedSize(horizontal: false, vertical: true)
        .padding(16)
        .frame(maxWidth: .infinity, minHeight: short ? 200 : 296, alignment: .bottomLeading)
        .background(alignment: .top) { picture }
        .background(Palette.surface)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        // The card opens the title; Resume, on top of it, plays.
        .onTapGesture { navigation.navigate(to: item.route) }
        .titleQuickActions(item)
        .accessibilityElement(children: .contain)
        .accessibilityAction(named: "Details") { navigation.navigate(to: item.route) }
        .accessibilityIdentifier("home-feature")
        .remoteControl("home-feature:details", label: "Details") { navigation.navigate(to: item.route) }
        .pageMargin()
        .padding(.bottom, 4)
    }

    private var picture: some View {
        Color.clear
            .overlay {
                AuthImage(path: item.backdrop ?? item.poster, placeholderTitle: "", targetSize: CGSize(width: 430, height: 206))
            }
            .clipped()
            .overlay {
                LinearGradient(stops: [.init(color: Palette.surface.opacity(0), location: 0.3), .init(color: Palette.surface.opacity(0.72), location: 0.68),
                                       .init(color: Palette.surface, location: 1)], startPoint: .top, endPoint: .bottom)
            }
            .frame(height: short ? nil : 206)
            .accessibilityHidden(true)
            .allowsHitTesting(false)
    }
}

// MARK: - iPad

enum EncorePadHome {
    static func topInset(height: CGFloat) -> CGFloat {
        16 + min(96, max(0, (height - 480) * 0.32))
    }

    static func withoutFeature(_ items: [Item], feature: TvTheaterFeature?) -> [Item] {
        guard let feature else { return items }
        return items.filter { $0.id != feature.item.id }
    }
}

private struct EncorePadFeature: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let feature: TvTheaterFeature
    @ObservedObject var presentation: HomeFeaturePresentation
    let safeTop: CGFloat
    let pageHeight: CGFloat
    /// Its file's facts, which Home's own list does not carry.
    @State private var loaded: ItemDetail?
    @State private var width: CGFloat = 0

    private var item: Item { feature.item }
    /// Nothing of the title featured before this one.
    private var detail: ItemDetail? { loaded?.item.id == item.id ? loaded : nil }
    private var facts: Item { detail?.item ?? item }
    private var file: MediaFile? { detail?.files?.first { $0.available != false } }
    /// A tall window has the room for what the title is about.
    private var tall: Bool { width > 0 && width < 1000 }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(feature.eyebrow.uppercased())
                .font(.footnote.bold()).tracking(1.3)
                .foregroundStyle(Palette.muted)
            DetailTitle(title: EncoreTitleFacts.heading(item),
                        logo: detail?.item.logo ?? detail?.ancestors?.last { $0.kind == "show" }?.logo,
                        size: CGSize(width: 420, height: 96)) {
                Text(EncoreTitleFacts.heading(item))
                    .font(.system(size: 56, weight: .bold))
                    .foregroundStyle(Palette.onBg)
                    .lineLimit(2).minimumScaleFactor(0.6)
            }
            .padding(.top, 6)
            if let line = EncoreTitleFacts.episodeLine(item) {
                Text(line).font(.headline).foregroundStyle(Palette.onBg).lineLimit(1).padding(.top, 6)
            }
            HStack(spacing: 12) {
                let line = EncoreTitleFacts.metadata(facts, durationMs: file?.durationMs ?? facts.runtimeMs)
                if !line.isEmpty { Text(line).font(.callout).foregroundStyle(Palette.muted).lineLimit(1) }
                MarqueePillRow(pills: EncoreTitleFacts.pills(facts, file: file), sourceFormat: file?.hdrFormat, touch: true)
                if let shared = item.shared { EncoreFrom(serverName: shared.serverName) }
            }
            .frame(minHeight: 24)
            .padding(.top, 10)
            if tall, let overview = item.overview ?? detail?.item.overview, !overview.isEmpty {
                Text(overview).font(.callout).lineSpacing(3).foregroundStyle(Palette.onBg.opacity(0.86))
                    .lineLimit(2).fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: 540, alignment: .leading)
                    .padding(.top, 12)
            }
            let progress = EncoreViewing(item)
            if let left = progress.remaining {
                HStack(spacing: 12) {
                    EncoreProgressBar(fraction: progress.fraction).frame(maxWidth: 320)
                    Text(left).font(.subheadline.weight(.medium)).foregroundStyle(Palette.onBg)
                }
                .padding(.top, 12)
            }
            HStack(spacing: 12) {
                EncoreFeaturePlay(item: item, presentation: presentation, fills: false)
                NavigationLink(value: item.route) { Text("Details") }
                    .buttonStyle(EncoreButtonStyle(fills: false))
                    .accessibilityIdentifier("theater-details")
                    .remoteControl("home-feature:details", label: "Details") { navigation.navigate(to: item.route) }
            }
            .padding(.top, 14)
        }
        .frame(maxWidth: 640, alignment: .leading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.top, EncorePadHome.topInset(height: pageHeight)).padding(.bottom, 36)
        .pageMargin()
        .background(alignment: .top) {
            EncoreTouchBackdrop(path: item.backdrop ?? detail?.item.backdrop ?? item.poster).padding(.top, -safeTop)
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .task(id: item.id) {
            guard !item.isShared, detail == nil, let read = try? await model.itemDetail(item.id), !Task.isCancelled else { return }
            loaded = read
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("home-feature")
    }
}

/// Artwork across the top of an iPad page, dark at the reading side and at the
/// foot.
struct EncoreTouchBackdrop: View {
    let path: String?
    var body: some View {
        Color.clear
            .overlay { AuthImage(path: path, placeholderTitle: "", targetSize: CGSize(width: 1200, height: 560)) }
            .clipped()
            .overlay {
                LinearGradient(stops: [.init(color: Palette.bg.opacity(0.94), location: 0), .init(color: Palette.bg.opacity(0.72), location: 0.38),
                                       .init(color: Palette.bg.opacity(0), location: 0.8)], startPoint: .leading, endPoint: .trailing)
            }
            .overlay {
                LinearGradient(stops: [.init(color: Palette.bg, location: 0), .init(color: Palette.bg.opacity(0), location: 0.38),
                                       .init(color: Palette.bg.opacity(0), location: 0.5), .init(color: Palette.bg, location: 1)],
                               startPoint: .top, endPoint: .bottom)
            }
            .accessibilityHidden(true)
            .allowsHitTesting(false)
    }
}
#endif
