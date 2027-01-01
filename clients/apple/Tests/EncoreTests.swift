import SwiftUI
import XCTest
@testable import plurx

@MainActor
final class EncoreTests: XCTestCase {
    private func makeStore() throws -> (SettingsStore, UserDefaults, String) {
        let name = "EncoreTests.\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        return (SettingsStore(defaults: defaults), defaults, name)
    }

    func testEncoreIsOfferedInTheLayoutPicker() {
        XCTAssertTrue(ViewerLayout.allCases.contains(.encore))
        XCTAssertEqual(ViewerLayout.encore.rawValue, "encore")
        XCTAssertEqual(ViewerLayout.encore.label, "Encore")
    }

    func testEncorePersistsAndAnUnknownLayoutStillFallsBack() throws {
        let (store, defaults, name) = try makeStore()
        defer { defaults.removePersistentDomain(forName: name) }
        store.layout = .encore
        XCTAssertEqual(defaults.string(forKey: "plurx.layout"), "encore")
        XCTAssertEqual(SettingsStore(defaults: defaults).layout, .encore)
        defaults.set("a-layout-from-a-newer-build", forKey: "plurx.layout")
        XCTAssertEqual(SettingsStore(defaults: defaults).layout, .standard)
    }

    func testOnlyMarqueeAndEncoreShareTheMarqueeFamily() {
        XCTAssertEqual(ViewerLayout.allCases.filter(\.isMarqueeFamily), [.marquee, .encore])
    }

    /// Choosing a layout moves nobody: the tab, its history and the other tabs'
    /// histories are the coordinator's, which no layout replaces.
    func testChoosingAndLeavingEncoreKeepsRouteAndHistory() {
        let model = AppModel(startServices: false)
        let before = model.layout
        defer { model.setLayout(before) }
        let navigation = RemoteNavigationCoordinator()
        navigation.selectedTab = .home
        navigation.navigate(to: .item(7))
        navigation.navigate(to: .item(8))
        for layout in [ViewerLayout.encore, .standard, .encore, .marquee] {
            model.setLayout(layout)
            XCTAssertEqual(navigation.selectedTab, .home)
            XCTAssertEqual(navigation.paths[.home], [.item(7), .item(8)])
        }
    }

    // MARK: Destinations

    private let everything = ServerFeatures.all

    func testTheTelevisionHasMoviesAndShowsForOneLibraryOfEach() {
        XCTAssertEqual(EncoreNavigation.televisionTabs(libraryKinds: ["show", "movie"], shared: false, features: everything),
                       [.home, .movies, .shows, .liveTv, .search])
        XCTAssertEqual(EncoreNavigation.televisionTabs(libraryKinds: ["movie"], shared: false, features: everything),
                       [.home, .movies, .liveTv, .search])
    }

    func testAnyOtherOrSharedLibraryMakesOneLibrariesTab() {
        for kinds in [["movie", "movie", "show"], ["movie", "show", "home"], ["movie", "book"], []] {
            XCTAssertEqual(EncoreNavigation.televisionTabs(libraryKinds: kinds, shared: false, features: everything),
                           [.home, .libraries, .liveTv, .search], "\(kinds)")
        }
        for shared in [true, nil] {
            XCTAssertEqual(EncoreNavigation.televisionTabs(libraryKinds: ["movie", "show"], shared: shared, features: everything),
                           [.home, .libraries, .liveTv, .search])
        }
    }

    func testWithoutLiveTVItsOtherViewsStayInReachAndThePillStaysAtFive() {
        func tabs(recordings: Bool, channels: Bool) -> [HomeTab] {
            EncoreNavigation.televisionTabs(libraryKinds: ["movie", "show"], shared: false,
                features: ServerFeatures(liveTv: false, recordings: recordings, sharedLibraries: true, libraryChannels: channels))
        }
        XCTAssertEqual(tabs(recordings: false, channels: false), [.home, .movies, .shows, .search])
        XCTAssertEqual(tabs(recordings: true, channels: false), [.home, .movies, .shows, .recordings, .search])
        XCTAssertEqual(tabs(recordings: true, channels: true), [.home, .libraries, .recordings, .libraryChannels, .search])
    }

    func testPhoneAndTabletTabsFollowOnlyWhatTheServerHas() {
        XCTAssertEqual(EncoreNavigation.phoneTabs(everything), [.home, .libraries, .liveTv, .search])
        XCTAssertEqual(EncoreNavigation.tabletTabs(everything), [.home, .libraries, .liveTv])
        XCTAssertEqual(EncoreNavigation.profileTabs(everything), [.recordings, .downloads, .settings])
        let plain = ServerFeatures(liveTv: false, recordings: false, sharedLibraries: false, libraryChannels: false)
        XCTAssertEqual(EncoreNavigation.phoneTabs(plain), [.home, .libraries, .search])
        XCTAssertEqual(EncoreNavigation.profileTabs(plain), [.downloads, .settings])
    }

    func testChannelsHasATabOnPhoneAndTabletOnlyWithoutLiveTV() {
        let channelsOnly = ServerFeatures(liveTv: false, recordings: false, sharedLibraries: false, libraryChannels: true)
        XCTAssertEqual(EncoreNavigation.phoneTabs(channelsOnly), [.home, .libraries, .libraryChannels, .search])
        XCTAssertEqual(EncoreNavigation.tabletTabs(channelsOnly), [.home, .libraries, .libraryChannels])
        func place(_ tab: HomeTab, _ features: ServerFeatures) -> EncoreNavigation.Placement {
            EncoreNavigation.place(.init(tab: tab, paths: [:]), tabs: EncoreNavigation.touchTabs(features), collection: library)
        }
        XCTAssertEqual(place(.libraryChannels, everything), .init(tab: .liveTv, paths: [:], liveView: .channels))
        XCTAssertEqual(place(.libraryChannels, channelsOnly), .init(tab: .libraryChannels, paths: [:]))
        XCTAssertEqual(place(.recordings, everything), .init(tab: .recordings, paths: [:]), "Behind the profile button, with a page of its own")
        XCTAssertEqual(LiveTvBrowseView.offered(everything), [.list, .guide, .recordings, .channels], "The only way to Channels")
        XCTAssertEqual(LiveTvBrowseView.offered(ServerFeatures(liveTv: true, recordings: false, sharedLibraries: true, libraryChannels: false)),
                       [.list, .guide])
    }

    private func library(_ kind: String) -> LibraryCollection {
        LibraryCollection(id: "category:" + kind, title: kind, kind: kind, libraries: [])
    }

    /// Settings is where the layout is chosen, so the pages to keep are the
    /// ones behind it.
    func testEnteringEncoreMovesALibraryToItsTabAndLeavingMovesItBack() {
        let films = library("movie")
        let before = EncoreNavigation.Placement(tab: .settings, paths: [.libraries: [.collection(films), .item(7)], .home: [.item(1)]])
        let inside = EncoreNavigation.place(before, tabs: [.home, .movies, .shows, .liveTv, .search], collection: library)
        XCTAssertEqual(inside.tab, .settings)
        XCTAssertEqual(inside.paths[.movies], [.item(7)])
        XCTAssertEqual(inside.paths[.libraries], [])
        XCTAssertEqual(inside.paths[.home], [.item(1)])
        let after = EncoreNavigation.place(inside, tabs: nil, collection: library)
        XCTAssertEqual(after.tab, .settings)
        XCTAssertEqual(after.paths[.libraries], [.collection(films), .item(7)])
        XCTAssertNil(after.paths[.movies])
        XCTAssertEqual(EncoreNavigation.place(after, tabs: nil, collection: library), after, "Settled")
    }

    func testALibraryTabThatGoesAwayLeavesTheViewerOnTheSamePage() {
        let on = EncoreNavigation.Placement(tab: .shows, paths: [.shows: [.item(9)], .movies: [.item(7)]])
        let moved = EncoreNavigation.place(on, tabs: [.home, .libraries, .liveTv, .search], collection: library)
        XCTAssertEqual(moved.tab, .libraries)
        XCTAssertEqual(moved.paths[.libraries], [.collection(library("show")), .item(9)])
    }

    func testRecordingsAndChannelsOpenInsideLiveTV() {
        let tabs: [HomeTab] = [.home, .movies, .shows, .liveTv, .search]
        let recordings = EncoreNavigation.place(.init(tab: .recordings, paths: [:]), tabs: tabs, collection: library)
        XCTAssertEqual(recordings.tab, .liveTv)
        XCTAssertEqual(recordings.liveView, .recordings)
        let channels = EncoreNavigation.place(.init(tab: .libraryChannels, paths: [:]), tabs: tabs, collection: library)
        XCTAssertEqual(channels.liveView, .channels)
        for tab in [HomeTab.recordings, .libraryChannels] {
            let elsewhere = EncoreNavigation.Placement(tab: tab, paths: [:])
            XCTAssertEqual(EncoreNavigation.place(elsewhere, tabs: nil, collection: library), elsewhere, "Other layouts keep their tabs")
        }
    }

    func testChannelsIsNeverTheSavedLiveTVView() throws {
        let name = "EncoreTests.\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        LiveTvBrowseView.guide.persist(defaults)
        LiveTvBrowseView.channels.persist(defaults)
        XCTAssertEqual(LiveTvBrowseView.persisted(defaults), .guide)
    }

    // MARK: Page edge

    func testATelevisionPageAddsNothingToTheSafeArea() {
        #if os(tvOS)
        XCTAssertEqual(EncoreMetrics.pageMargin, 0)
        #else
        XCTAssertEqual(EncoreMetrics.pageMargin, screenHPad)
        #endif
        XCTAssertEqual(EnvironmentValues().pageMargin, screenHPad, "Every other layout keeps its margin")
    }

    #if os(iOS)
    // MARK: Containers

    func testAPhoneKeepsTheBottomPillAndATabletGetsAPillOrASidebar() {
        for width in [375.0, 440, 932] {
            for compact in [true, false] {
                let phone = EncoreShellGeometry(phone: true, compact: compact, width: width, sidebarOpen: true)
                XCTAssertEqual(phone.style, .bottomPill)
                XCTAssertEqual(phone.contentInsets.bottom, EncoreShellMetrics.bottomInset)
                XCTAssertEqual(phone.leading, 0)
            }
        }
        XCTAssertEqual(EncoreShellGeometry(phone: false, compact: true, width: 507, sidebarOpen: true).style, .bottomPill)
        XCTAssertEqual(EncoreShellGeometry(phone: false, compact: false, width: 678, sidebarOpen: true).style, .topPill)
        XCTAssertEqual(EncoreShellGeometry(phone: false, compact: false, width: 834, sidebarOpen: false).style, .topPill)
        let sidebar = EncoreShellGeometry(phone: false, compact: false, width: 834, sidebarOpen: true)
        XCTAssertEqual(sidebar.style, .sidebar)
        XCTAssertEqual(sidebar.leading, EncoreShellMetrics.sidebarWidth)
        XCTAssertEqual(sidebar.contentInsets, .zero)
    }

    func testAPopoverPointsAtTheControlThatOpenedIt() {
        let page = CGRect(x: 272, y: 0, width: 900, height: 800)
        let opener = CGRect(x: 600, y: 100, width: 80, height: 44)
        XCTAssertEqual(EncoreChoicePresentationMetrics.anchor(opener: opener, presenter: page),
                       CGRect(x: 328, y: 100, width: 80, height: 44))
        XCTAssertEqual(EncoreChoicePresentationMetrics.anchor(opener: nil, presenter: page).midX, 450.5)
        XCTAssertFalse(EncoreChoicePresentationMetrics.isPopover(phone: true, compact: false))
        XCTAssertFalse(EncoreChoicePresentationMetrics.isPopover(phone: false, compact: true))
        XCTAssertTrue(EncoreChoicePresentationMetrics.isPopover(phone: false, compact: false))
    }
    #endif
}
