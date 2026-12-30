import SwiftUI

#if os(iOS)
/// iPhone and iPad (design §3): a docked inspector with the tab row, or a
/// sheet whose Overview rows open a topic and whose chevron returns to
/// Overview. One scrolling body per surface, with a scroll indicator.
struct PlaybackInfoTouchPanel: View {
    let document: PlaybackInfoDocument
    @Binding var navigation: PlaybackInfoNavigation
    let surface: PlaybackInfoSurface
    let stripPinned: Bool
    let onTogglePin: (() -> Void)?
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            if surface.showsTabs { tabs }
            Rectangle().fill(PlaybackInfoStyle.border).frame(height: 1)
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: PlaybackInfoStyle.space24) {
                        page
                    }
                    .padding(.horizontal, PlaybackInfoStyle.space24)
                    .padding(.vertical, PlaybackInfoStyle.space16)
                    .id(navigation.page)
                }
                .scrollIndicators(.visible)
                .onChange(of: navigation) { _, nav in
                    if let group = nav.group { withAnimation { proxy.scrollTo(group, anchor: .top) } }
                }
                .onAppear { if let group = navigation.group { proxy.scrollTo(group, anchor: .top) } }
            }
        }
    }

    // MARK: Header

    @ViewBuilder private var header: some View {
        if surface == .docked {
            HStack(alignment: .top, spacing: PlaybackInfoStyle.space8) {
                VStack(alignment: .leading, spacing: PlaybackInfoStyle.space4) {
                    Text("PLAYBACK INFO").font(PlaybackInfoStyle.secondaryStrong).foregroundStyle(PlaybackInfoStyle.text2)
                    Text(document.title).font(PlaybackInfoStyle.bodyStrong).lineLimit(2)
                    PlaybackInfoStateLine(state: document.state)
                }
                Spacer(minLength: 0)
                pinButton
                closeButton
            }
            .padding(.leading, PlaybackInfoStyle.space24)
            .padding(.trailing, PlaybackInfoStyle.space8)
            .padding(.top, PlaybackInfoStyle.space16)
        } else {
            HStack(spacing: PlaybackInfoStyle.space4) {
                if navigation.page != .overview {
                    Button { open(.overview) } label: {
                        Image(systemName: "chevron.left").frame(minWidth: PlaybackInfoStyle.target, minHeight: PlaybackInfoStyle.target)
                    }
                    .accessibilityLabel("Overview")
                }
                Text(navigation.page == .overview ? "Playback info" : navigation.page.label)
                    .font(PlaybackInfoStyle.bodyStrong)
                    .padding(.leading, navigation.page == .overview ? PlaybackInfoStyle.space16 : 0)
                    .accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
                if navigation.page == .overview { pinButton }
                closeButton
            }
            .padding(.trailing, PlaybackInfoStyle.space8)
            .padding(.leading, navigation.page == .overview ? PlaybackInfoStyle.space8 : PlaybackInfoStyle.space4)
            .padding(.vertical, PlaybackInfoStyle.space4)
        }
    }

    @ViewBuilder private var pinButton: some View {
        if let onTogglePin {
            Button(action: onTogglePin) {
                Image(systemName: stripPinned ? "rectangle.topthird.inset.filled" : "rectangle.topthird.inset")
                    .foregroundStyle(stripPinned ? PlaybackInfoStyle.accent : PlaybackInfoStyle.text)
                    .frame(minWidth: PlaybackInfoStyle.target, minHeight: PlaybackInfoStyle.target)
            }
            .accessibilityLabel(stripPinned ? "Unpin stats strip" : "Pin stats strip")
            .accessibilityAddTraits(stripPinned ? .isSelected : [])
        }
    }

    private var closeButton: some View {
        Button(action: onClose) {
            Image(systemName: "xmark").frame(minWidth: PlaybackInfoStyle.target, minHeight: PlaybackInfoStyle.target)
        }
        .accessibilityLabel("Close playback info")
        .keyboardShortcut(.escape, modifiers: [])
    }

    private var tabs: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: PlaybackInfoStyle.space16) {
                ForEach(document.pages) { page in
                    Button { open(page) } label: {
                        VStack(spacing: PlaybackInfoStyle.space8) {
                            Text(page.tabLabel)
                                .font(navigation.page == page ? PlaybackInfoStyle.bodyStrong : PlaybackInfoStyle.body)
                                .foregroundStyle(navigation.page == page ? PlaybackInfoStyle.text : PlaybackInfoStyle.text2)
                            Rectangle().fill(navigation.page == page ? PlaybackInfoStyle.accent : .clear).frame(height: 2)
                        }
                        .frame(minHeight: PlaybackInfoStyle.target)
                        .fixedSize()
                    }
                    .accessibilityAddTraits(navigation.page == page ? .isSelected : [])
                }
            }
            .padding(.horizontal, PlaybackInfoStyle.space24)
        }
        .padding(.top, PlaybackInfoStyle.space8)
    }

    // MARK: Pages

    @ViewBuilder private var page: some View {
        switch navigation.page {
        case .overview: overview
        case .diagnostics:
            groups(.diagnostics)
            ShareLink(item: PlaybackInfoModel.report(document)) {
                Label("Share report", systemImage: "square.and.arrow.up")
                    .font(PlaybackInfoStyle.bodyStrong)
                    .frame(maxWidth: .infinity, minHeight: PlaybackInfoStyle.target)
                    .overlay(RoundedRectangle(cornerRadius: PlaybackInfoStyle.radius).stroke(PlaybackInfoStyle.border))
            }
            .foregroundStyle(PlaybackInfoStyle.text)
        default: groups(navigation.page)
        }
    }

    private func groups(_ page: PlaybackInfoPage) -> some View {
        ForEach(document.groups(page)) { group in
            PlaybackInfoGroupView(group: group).id(group.title ?? group.id)
        }
    }

    private var overview: some View {
        VStack(alignment: .leading, spacing: 0) {
            if surface != .docked {
                PlaybackInfoStateLine(state: document.state, title: document.title)
                    .padding(.bottom, PlaybackInfoStyle.space8)
            }
            PlaybackInfoMethodBlock(document: document)
                .padding(.bottom, PlaybackInfoStyle.space16)
            ForEach(document.topics) { topic in
                Rectangle().fill(PlaybackInfoStyle.border).frame(height: 1)
                Button { open(topic.page, group: topic.group, from: topic.id) } label: {
                    HStack(spacing: PlaybackInfoStyle.space8) {
                        PlaybackInfoTopicText(topic: topic)
                        Image(systemName: "chevron.right").font(PlaybackInfoStyle.secondary)
                            .foregroundStyle(PlaybackInfoStyle.text2)
                    }
                    .padding(.vertical, PlaybackInfoStyle.space12)
                    .frame(minHeight: PlaybackInfoStyle.target)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(topic.spokenPhrase)
                .accessibilityAddTraits(.isButton)
            }
        }
    }

    private func open(_ page: PlaybackInfoPage, group: String? = nil, from topic: String? = nil) {
        withAnimation(.easeInOut(duration: 0.2)) {
            navigation = PlaybackInfoNavigation(page: page, returnTopic: topic ?? navigation.returnTopic, group: group)
        }
    }
}

/// The phone sheet's chrome: a grabber, swipe down to close.
struct PlaybackInfoSheetChrome<Content: View>: View {
    let showsGrabber: Bool
    let onClose: () -> Void
    @ViewBuilder let content: Content
    @State private var drag: CGFloat = 0

    var body: some View {
        VStack(spacing: 0) {
            if showsGrabber {
                Capsule().fill(PlaybackInfoStyle.text2.opacity(0.6)).frame(width: 36, height: 5)
                    .padding(.vertical, PlaybackInfoStyle.space8)
                    .frame(maxWidth: .infinity)
                    .contentShape(Rectangle())
                    .gesture(dragToClose)
                    .accessibilityLabel("Close playback info")
                    .accessibilityAddTraits(.isButton)
                    .accessibilityAction { onClose() }
            }
            content
        }
        .background {
            // Past the safe area, so the sheet meets the screen edge.
            UnevenRoundedRectangle(topLeadingRadius: showsGrabber ? 12 : 0, topTrailingRadius: showsGrabber ? 12 : 0)
                .fill(PlaybackInfoStyle.bg)
                .ignoresSafeArea()
        }
        .offset(y: max(0, drag))
        .environment(\.colorScheme, .dark)
    }

    private var dragToClose: some Gesture {
        DragGesture()
            .onChanged { drag = $0.translation.height }
            .onEnded { value in
                if value.translation.height > 80 || value.predictedEndTranslation.height > 200 { onClose() }
                withAnimation(.easeOut(duration: 0.2)) { drag = 0 }
            }
    }
}
#endif
