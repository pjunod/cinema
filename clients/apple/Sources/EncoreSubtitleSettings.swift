import Foundation

/// The account's subtitle defaults and, for an administrator, the server's AI
/// subtitle settings. Encore saves each one as it is chosen: there is no Save
/// button to forget.
@MainActor
final class EncoreSubtitleSettings: ObservableObject {
    static let modes: [(id: String, label: String)] = [("auto", "Only for foreign audio"), ("always", "Always"), ("off", "Off")]
    static let audiences: [(id: String, label: String)] = [("everyone", "Everyone"), ("admins", "Administrators")]
    static let qualities: [(id: String, label: String)] = [("fast", "Fast"), ("balanced", "Balanced"), ("best", "Best")]
    private static let languageCodes = ["eng", "deu", "spa", "fra", "ita", "por", "jpn", "kor", "zho", "ara", "hin", "rus", "tur", "vie", "nld"]

    @Published private(set) var preferences: AISubtitlePreferences?
    /// Nil for anyone but an administrator.
    @Published private(set) var server: AISubtitleSettings?
    @Published private(set) var problem: String?
    /// The last defaults the server is known to hold.
    private var savedPreferences: AISubtitlePreferences?
    private var wantedPreferences: AISubtitlePreferences?
    private var savingPreferences = false
    private var saving = false
    private var serverChanged = false

    /// The offered languages by name, with whichever one is already saved.
    static func languages(including saved: String) -> [(id: String, label: String)] {
        Set(languageCodes + [saved]).map { ($0, name($0)) }.sorted { $0.1.localizedStandardCompare($1.1) == .orderedAscending }
    }
    static func name(_ code: String) -> String { Locale.current.localizedString(forLanguageCode: code) ?? code }

    func load(_ model: AppModel) async {
        do {
            let api = Self.api(model)
            let reply: CaptionHTTPReply<AISubtitlePreferences> = try await api.caption("ai-subtitles/preferences")
            if !savingPreferences { preferences = reply.value; savedPreferences = reply.value }
            if try await api.me().isAdmin == true { try await loadServer(api) }
            problem = nil
        } catch { if !Task.isCancelled { problem = error.localizedDescription } }
    }

    /// One save at a time, and the newest choice last: a reply to an older one
    /// never replaces what was chosen since. A choice that cannot be saved
    /// goes back to what the server holds.
    func choose(_ value: AISubtitlePreferences, model: AppModel) async {
        preferences = value
        wantedPreferences = value
        guard !savingPreferences else { return }
        savingPreferences = true
        defer { savingPreferences = false }
        while let next = wantedPreferences {
            wantedPreferences = nil
            do {
                let reply: CaptionHTTPReply<AISubtitlePreferences> = try await Self.api(model).caption(
                    "ai-subtitles/preferences", method: "PUT", body: next.body)
                savedPreferences = reply.value
                model.setLanguages(audio: model.audioLang, sub: reply.value.mode == "off" ? "off" : reply.value.language)
                if wantedPreferences == nil { preferences = reply.value; problem = nil }
            } catch where wantedPreferences == nil {
                preferences = savedPreferences
                problem = "Not saved: \(error.localizedDescription)"
            } catch { /* A newer choice is waiting, and says how it went. */ }
        }
    }

    /// The server refuses a save made against an older revision, so a second
    /// choice made during a save waits for it and goes out against the new one.
    func change(_ model: AppModel, _ edit: (inout AISubtitleSettings) -> Void) async {
        guard var value = server else { return }
        edit(&value)
        server = value
        serverChanged = true
        guard !saving else { return }
        saving = true
        defer { saving = false }
        let api = Self.api(model)
        do {
            while serverChanged, let wanted = server {
                serverChanged = false
                let _: CaptionHTTPReply<AISubtitleSettings> = try await api.caption("ai-subtitles/settings", method: "PUT", body: wanted.body)
                let saved: CaptionHTTPReply<AISubtitleSettings> = try await api.caption("ai-subtitles/settings")
                server = serverChanged ? saved.value.keepingChoices(of: server ?? wanted) : saved.value
            }
            problem = nil
        } catch {
            serverChanged = false
            problem = "Not saved: \(error.localizedDescription)"
            try? await loadServer(api)
        }
    }

    private func loadServer(_ api: PlurxAPI) async throws {
        let reply: CaptionHTTPReply<AISubtitleSettings> = try await api.caption("ai-subtitles/settings")
        server = reply.value
    }
    private static func api(_ model: AppModel) -> PlurxAPI {
        model.requireAPI().captionOwner(generation: Session.shared.playbackAuthorization.generation)
    }
}

extension AISubtitleSettings {
    /// This revision, holding what the viewer has chosen since it was read.
    func keepingChoices(of other: AISubtitleSettings) -> AISubtitleSettings {
        var value = self
        value.downloadMatch = other.downloadMatch
        value.translateText = other.translateText
        value.fromAudio = other.fromAudio
        value.aheadOfTime = other.aheadOfTime
        value.who = other.who
        value.quality = other.quality
        return value
    }
}
