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

    private var columns: [GridItem] {
        [GridItem(.adaptive(minimum: model.posterSize.posterWidth), spacing: 18, alignment: .top)]
    }

    var body: some View {
        ScrollViewReader { proxy in
            VStack(alignment: .leading, spacing: 18) {
                #if os(tvOS)
                TextField("Search movies, shows, and episodes", text: $query,
                          prompt: Text("Search movies, shows, and episodes").foregroundColor(Palette.muted))
                    .foregroundStyle(Palette.onBg)
                    .padding(.horizontal, screenHPad)
                    .padding(.top, 8)
                    .remoteControl("search:field", label: "Search") {}
                #endif

                if let error {
                    HStack {
                        Text("Search unavailable: \(error)").foregroundStyle(Palette.muted)
                        Button("Retry") { retryGeneration += 1 }
                            .shelfActionButtonStyle()
                            .accessibilityIdentifier("search:retry")
                            .remoteControl("search:retry", label: "Retry search") { retryGeneration += 1 }
                    }.padding(.horizontal, screenHPad)
                }
                if searching {
                    ProgressView("Searching…").tint(Palette.accent)
                        .padding(.horizontal, screenHPad)
                }
                ScrollView {
                    searchContent
                    .padding(.horizontal, screenHPad)
                    .padding(.bottom, 36)
                }
            }
        .background(Palette.bg.ignoresSafeArea())
        .navigationTitle("Search")
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        .searchable(text: $query, prompt: "Movies, shows, and episodes")

        #endif
        .onTitleChange { results = results.applyingReaderState(of: $0) }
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
        if query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            ContentUnavailableView(
                "Find something to watch",
                systemImage: "magnifyingglass",
                description: Text("Search across every library share on this Cinema server.")
            )
            .frame(maxWidth: .infinity)
        } else if hasSearched && results.isEmpty && error == nil && !searching {
            ContentUnavailableView(
                "No results",
                systemImage: "magnifyingglass",
                description: Text("Try another title or a broader phrase.")
            )
            .frame(maxWidth: .infinity)
        } else if !results.isEmpty {
            Text("\(results.count) \(results.count == 1 ? "result" : "results")")
                #if os(tvOS)
                .font(.system(size: 22, weight: .medium))
                #else
                .font(.system(.subheadline, design: .monospaced))
                #endif
                .foregroundColor(Palette.muted)
            LazyVGrid(columns: columns, alignment: .leading, spacing: 24) {
                ForEach(results) { item in
                    NavigationLink(value: Route.item(item.id)) {
                        PosterCard(
                            item: item,
                            width: model.posterSize.posterWidth
                        )
                    }
                    .posterButtonStyle()
                    .titleQuickActions(item)
                    .id(item.id)
                    .remoteControl("search:item:\(item.id)", label: item.title) { remoteNavigation.navigate(to: .item(item.id)) }
                }
            }
        }
    }

    private func updateRemoteOrder() {
        remoteNavigation.setOrder(scope: "search", keys: ["search:field"] + (error == nil ? [] : ["search:retry"]) + results.map { "search:item:\($0.id)" }, columns: 1)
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
