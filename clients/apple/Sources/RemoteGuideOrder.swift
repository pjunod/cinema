import Foundation

/// Programme times, not just channel identity, define guide focus identity.
enum RemoteGuideOrder {
    /// `tool` is the toolbar's own menu: Guide time, or More where that menu
    /// has moved into it.
    static func keys(_ rows: [(channelID: String, programmeStarts: [Int])], tool: String = "live:guide-time") -> [String] {
        ["live:channels", "live:guide", tool, "live:captions"] + rows.flatMap { row in
            ["live:channel:" + row.channelID] + row.programmeStarts.map { "live:programme:" + row.channelID + ":" + String($0) }
        }
    }
}
