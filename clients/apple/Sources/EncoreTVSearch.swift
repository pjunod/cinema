#if os(tvOS)
import SwiftUI

/*
 Encore's Search on Apple TV (rendering `gtv-search`): one line that stays put,
 with the field, Clear and the count, over the shared poster grid.
 Focus map: docs/clients/ENCORE-TV-FOCUS-MAPS.md §2.7.
 */
struct EncoreTVSearchLine: View {
    @Binding var query: String
    /// `12 results`, or what the page is doing about finding them.
    let status: String?
    let focus: FocusState<String?>.Binding
    let clear: () -> Void
    @State private var typing = false
    private let prompt = "Movies, shows and episodes"

    var body: some View {
        HStack(spacing: 28) {
            let type = { typing = true }
            Button(action: type) {
                HStack(spacing: 20) {
                    Image(systemName: "magnifyingglass")
                    Text(query.isEmpty ? prompt : query)
                        .fontWeight(.medium)
                        .opacity(query.isEmpty ? 0.68 : 1)
                        .lineLimit(1)
                    Spacer(minLength: 0)
                }
                .font(.system(size: MarqueeTVMetrics.body))
                .frame(width: 840)
            }
            .buttonStyle(EncoreTVChipStyle(height: 88, lift: 1.015))
            .focused(focus, equals: "search:field")
            .accessibilityLabel("Search")
            .accessibilityValue(query)
            .accessibilityIdentifier("search:field")
            .remoteControl("search:field", label: "Search", activate: type)
            if !query.isEmpty {
                Button(action: clear) {
                    HStack(spacing: 12) { Image(systemName: "xmark"); Text("Clear") }
                }
                .buttonStyle(EncoreTVChipStyle(height: 60))
                .focused(focus, equals: "search:clear")
                .accessibilityIdentifier("search:clear")
                .remoteControl("search:clear", label: "Clear", activate: clear)
            }
            if let status {
                Text(status)
                    .font(.system(size: 26, weight: .medium))
                    .foregroundStyle(Palette.muted)
                    .accessibilityIdentifier("search:count")
            }
            Spacer(minLength: 0)
        }
        .frame(height: 88)
        .marqueeProbe("search:line")
        .encoreTVKeyboard(isPresented: $typing, text: $query, prompt: prompt)
        .padding(.bottom, 8)
        .focusSection()
        .defaultFocus(focus, "search:field", priority: .userInitiated)
    }
}
#endif
