import SwiftUI

struct SearchView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    @State private var searchNonce = UUID()
    @State private var query = ""
    @State private var results: [Item] = []
    @State private var searching = false
    @State private var hasSearched = false
    @State private var error: String?
    @State private var retryGeneration = 0
    @State private var resultBookmark: Int?
    @State private var resultsOwnedFocus = false
    @Environment(\.encoreLayout) private var encoreLayout
    #if os(tvOS)
    @FocusState private var encoreFocus: String?
    private var encoreTV: Bool { encoreLayout }
    /// Where the page is entered: the title that was opened, or the field.
    private var encoreTarget: String {
        resultBookmark.flatMap { id in results.contains { $0.id == id } ? "search:item:\(id)" : nil } ?? "search:field"
    }
    private var encoreStatus: String? {
        if searching && results.isEmpty { return "Searching\u{2026}" }
        return hasSearched && error == nil ? resultCount : nil
    }
    /// Focus reaches the field before Clear goes: a control that vanishes under
    /// focus leaves it wherever the television likes.
    private func clearSearch() {
        remoteNavigation.focusControl(scope: "search", key: "search:field")
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(80))
            query = ""
        }
    }
    #else
    private var encoreTV: Bool { false }
    #endif
    private var resultCount: String { "\(results.count) \(results.count == 1 ? "result" : "results")" }

    private var posterWidth: CGFloat { encoreTV ? EncoreTVGrid.width(model.posterSize) : model.posterSize.posterWidth }
    private var columns: [GridItem] {
        encoreTV ? EncoreTVGrid.columns(model.posterSize) : [GridItem(.adaptive(minimum: model.posterSize.posterWidth), spacing: 18, alignment: .top)]
    }

    var body: some View {
        ScrollViewReader { proxy in
            VStack(alignment: .leading, spacing: encoreTV ? 0 : 18) {
                #if os(tvOS)
                if encoreTV {
                    EncoreTVSearchLine(query: $query, status: encoreStatus, focus: $encoreFocus, clear: clearSearch)
                } else {
                TextField("Search movies, shows, and episodes", text: $query,
                          prompt: Text("Search movies, shows, and episodes").foregroundColor(Palette.muted))
                    .foregroundStyle(Palette.onBg)
                    .pageMargin()
                    .padding(.top, 8)
                    .remoteControl("search:field", label: "Search") {}
                }
                #endif

                if let error, !encoreTV {
                    HStack {
                        Text("Search unavailable: \(error)").foregroundStyle(Palette.muted)
                        Button("Retry") { retryGeneration += 1 }
                            .shelfActionButtonStyle()
                            .accessibilityIdentifier("search:retry")
                            .remoteControl("search:retry", label: "Retry search") { retryGeneration += 1 }
                    }.pageMargin()
                }
                if searching && !encoreTV {
                    ProgressView("Searching…").tint(Palette.accent)
                        .pageMargin()
                }
                ScrollView {
                    searchContent
                    .pageMargin()
                    .padding(.top, encoreTV ? 36 : 0)
                    .padding(.bottom, encoreTV ? 60 : 36)
                }
                .encorePageScroll()
            }
        #if os(tvOS)
        .modifier(EncoreTVPageEntry(focus: $encoreFocus, target: encoreTarget))
        .task {
            // The tab's own request can come before this page is on screen,
            // where it is granted to nothing.
            guard encoreTV else { return }
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled, remoteNavigation.activeScope == "search", encoreFocus == nil else { return }
            encoreFocus = encoreTarget
        }
        #endif
        .background(Palette.bg.ignoresSafeArea())
        .navigationTitle(encoreTV ? "" : "Search")
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        .searchable(text: $query, prompt: "Movies, shows, and episodes")

        #endif
        .onTitleChange { results = results.applyingReaderState(of: $0) }
        .environment(\.encoreSharedMarks, true)
        .remoteScope("search")
        .onAppear {
            updateRemoteOrder()
            remoteNavigation.setSearch(scope: "search", nonce: searchNonce) { query = $0 }
        }
        .onDisappear { remoteNavigation.removeSearch(scope: "search", nonce: searchNonce); searchNonce = UUID() }
        .onChange(of: results.map(\.id)) { previous, current in
            updateRemoteOrder()
            guard let saved = resultBookmark else { return }
            resultBookmark = TVLibraryNavigation.survivingBookmark(saved, previous: previous, current: current)
            if remoteNavigation.activeScope == "search", resultsOwnedFocus, !current.contains(saved) {
                remoteNavigation.focusControl(scope: "search", key: resultBookmark.map { "search:item:\($0)" } ?? "search:field")
            }
        }
        .onRemoteFocusChange(remoteNavigation) {
            guard remoteNavigation.activeScope == "search", let key = remoteNavigation.focusedKey else { return }
            resultsOwnedFocus = key.hasPrefix("search:item:")
            if resultsOwnedFocus { resultBookmark = Int(key.dropFirst(12)) }
        }
        .onChange(of: error) { _, _ in updateRemoteOrder() }
        .onChange(of: query) { _, _ in
            guard encoreTV else { return }
            // Another question: nothing of the last answer is worth returning to.
            resultBookmark = nil
            updateRemoteOrder()
        }
        .onChange(of: remoteNavigation.focusRequestRevision) { _, _ in
            let key = remoteNavigation.requestedFocus
            guard remoteNavigation.activeScope == "search", let key, key.hasPrefix("search:item:"), let id = Int(key.dropFirst(12)) else { return }
            proxy.scrollTo(id, anchor: .center)
        }
        .task(id: "\(retryGeneration):\(query)") { await performSearch() }
        }
    }

    @ViewBuilder
    private var searchContent: some View {
        #if os(tvOS)
        if encoreTV, let error {
            EncoreTVMessage(symbol: "exclamationmark.triangle", title: "Search is not available", detail: error,
                            button: "Try again", key: "search:retry", takesFocus: false) {
                remoteNavigation.focusControl(scope: "search", key: "search:field")
                retryGeneration += 1
            }
            .padding(.top, 140)
        } else { answer }
        #else
        answer
        #endif
    }

    @ViewBuilder
    private var answer: some View {
        if query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            ContentUnavailableView(
                "Find something to watch",
                systemImage: "magnifyingglass",
                description: Text("Search across every library share on this Cinema server.")
            )
            .frame(maxWidth: .infinity)
            .padding(.top, encoreTV ? 140 : 0)
        } else if hasSearched && results.isEmpty && error == nil && !searching {
            ContentUnavailableView(
                "No results",
                systemImage: "magnifyingglass",
                description: Text("Try another title or a broader phrase.")
            )
            .frame(maxWidth: .infinity)
            .padding(.top, encoreTV ? 140 : 0)
        } else if !results.isEmpty {
            if !encoreTV {
            Text(resultCount)
                #if os(tvOS)
                .font(.system(size: 22, weight: .medium))
                #else
                .font(.system(.subheadline, design: .monospaced))
                #endif
                .foregroundColor(Palette.muted)
            }
            LazyVGrid(columns: columns, alignment: .leading, spacing: encoreTV ? EncoreTVGrid.rowSpacing : 24) {
                ForEach(results) { item in
                    NavigationLink(value: item.route) {
                        PosterCard(
                            item: item,
                            width: posterWidth
                        )
                    }
                    .posterButtonStyle()
                    .titleQuickActions(item)
                    .id(item.id)
                    #if os(tvOS)
                    .focused($encoreFocus, equals: "search:item:\(item.id)")
                    #endif
                    .accessibilityIdentifier("search:item:\(item.id)")
                    .remoteControl("search:item:\(item.id)", label: item.title) { remoteNavigation.navigate(to: item.route) }
                }
            }
        }
    }

    private func updateRemoteOrder() {
        remoteNavigation.setOrder(scope: "search", keys: ["search:field"] + (encoreTV && !query.isEmpty ? ["search:clear"] : []) + (error == nil ? [] : ["search:retry"]) + results.map { "search:item:\($0.id)" }, columns: 1)
    }

    private func performSearch() async {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            results = []
            hasSearched = false
            error = nil
            searching = false
            return
        }

        do {
            try await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled else { return }
            searching = true
            error = nil
            let found = try await model.search(trimmed)
            guard !Task.isCancelled, query.trimmingCharacters(in: .whitespacesAndNewlines) == trimmed else { return }
            results = found.sorted { left, right in
                let leftExact = left.title.localizedCaseInsensitiveCompare(trimmed) == .orderedSame
                let rightExact = right.title.localizedCaseInsensitiveCompare(trimmed) == .orderedSame
                if leftExact != rightExact { return leftExact }
                return left.title.localizedStandardCompare(right.title) == .orderedAscending
            }
            hasSearched = true
        } catch is CancellationError {
            return
        } catch {
            guard !Task.isCancelled, query.trimmingCharacters(in: .whitespacesAndNewlines) == trimmed else { return }
            self.error = (error as? LocalizedError)?.errorDescription ?? error.localizedDescription
            hasSearched = true
        }
        searching = false
    }
}
