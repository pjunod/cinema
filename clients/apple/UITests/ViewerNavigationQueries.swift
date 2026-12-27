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
}
