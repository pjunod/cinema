import XCTest

enum ViewerLayoutChoice: String { case standard, meridian, marquee, encore }
extension XCUIApplication {
    /// Root destinations have a semantic identifier under either chrome. This
    /// query remains valid when a rail replaces the platform's tab-bar widget.
    func viewerTab(_ title: String) -> XCUIElement {
        let meridian = buttons["viewer-tab-" + title]
        if meridian.exists { return meridian }
        // Marquee's bar names every button in it after the bar.
        let marquee = buttons.matching(identifier: "marquee-top-bar").matching(NSPredicate(format: "label == %@", title)).firstMatch
        if marquee.exists { return marquee }
        let named = NSPredicate(format: "label == %@ OR label BEGINSWITH %@", title, title + " · ")
        let bar = tabBars.buttons.matching(named).firstMatch
        #if os(iOS)
        // An iPad's tabs float at the top and are not inside a tab bar element.
        if !bar.exists {
            let floating = buttons.matching(named).firstMatch
            if floating.exists { return floating }
        }
        #endif
        return bar
    }

    /// `viewerTab` picks the chrome on screen when it is called. Straight after
    /// a launch there is none yet, so it returns the platform's tab bar, and a
    /// wait on that never sees Meridian's rail or the top bar appear. This looks
    /// again until the tab is there or the time is up.
    func viewerTab(_ title: String, waiting timeout: TimeInterval) -> XCUIElement {
        let deadline = Date().addingTimeInterval(timeout)
        var tab = viewerTab(title)
        while !tab.exists && Date() < deadline {
            _ = tab.waitForExistence(timeout: 1)
            tab = viewerTab(title)
        }
        return tab
    }
}
