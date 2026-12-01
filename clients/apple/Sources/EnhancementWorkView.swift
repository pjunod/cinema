import SwiftUI

/// The job view behind "View job": a Dolby Vision title scan or refit job as
/// stages, what it unlocks and what happens if it fails. Viewer-safe; an admin
/// also sees the node and last error and can cancel.
struct EnhancementWork: Codable, Equatable {
    var jobId: String
    var title: String = ""
    /// `queued` | `running` | `cancelling` | `succeeded` | ... (server's words).
    var state: String = ""
    var item: Item?
    var fileId: Int?
    var stages: [Stage] = []
    var unlocks: String?
    var fallback: String?
    var admin: Admin?

    struct Item: Codable, Equatable { var id: Int; var title: String }
    struct Stage: Codable, Equatable, Identifiable {
        var id: String
        var label: String
        /// `done` | `current` | `todo`.
        var state: String
        var detail: String?
        var atMs: Int?
    }
    struct Admin: Codable, Equatable {
        var nodeId: String?
        var lastErrorCode: String?
        var cancellable: Bool = false
    }

    /// Keep refreshing while the job can still change.
    var isLive: Bool { ["queued", "running", "cancelling"].contains(state) }
}

/// Identifies the job a sheet shows.
struct EnhancementJobRef: Identifiable, Equatable {
    let id: String
}

struct EnhancementWorkView: View {
    let jobId: String
    let close: () -> Void
    @EnvironmentObject private var model: AppModel
    @State private var work: EnhancementWork?
    @State private var error: String?
    @State private var cancelling = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    RowHeading(text: "Background job")
                    Spacer()
                    Button("Done", action: close).buttonStyle(.plain).foregroundStyle(Palette.accent)
                }
                .padding(.bottom, 10)
                if let work {
                    content(work)
                } else if let error {
                    Text(error).foregroundStyle(Palette.muted)
                } else {
                    ProgressView().padding(.top, 20)
                }
            }
            .padding(24)
            .frame(maxWidth: 720, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .background(Palette.bg.ignoresSafeArea())
        .task(id: jobId) {
            while !Task.isCancelled {
                await refresh()
                guard work?.isLive == true else { return }
                try? await Task.sleep(for: .seconds(10))
            }
        }
    }

    @ViewBuilder
    private func content(_ work: EnhancementWork) -> some View {
        Text(work.title)
            .font(.system(size: FactMetrics.valueSize + 7, weight: .bold, design: .rounded))
            .foregroundStyle(Palette.onBg)
            .padding(.bottom, 4)
        if let item = work.item {
            Text(item.title).font(.system(size: FactMetrics.valueSize, design: .rounded))
                .foregroundStyle(Palette.muted).padding(.bottom, 12)
        }
        HairlineDivider()
        VStack(alignment: .leading, spacing: 10) {
            ForEach(work.stages) { stage in
                HStack(alignment: .top) {
                    StageLine(marker: PictureRowView.marker(stage.state), label: stage.label, detail: stage.detail)
                    if let at = Self.time(stage.atMs) {
                        Text(at).font(.system(size: FactMetrics.labelSize + 1, design: .rounded))
                            .foregroundStyle(Palette.muted)
                    }
                }
            }
        }
        .padding(.vertical, FactMetrics.rowPadding + 4)
        if let unlocks = work.unlocks { labelled("Unlocks", unlocks) }
        if let fallback = work.fallback { labelled("If it fails", fallback) }
        if let admin = work.admin {
            labelled("Node", admin.nodeId ?? "Unassigned")
            if let code = admin.lastErrorCode { labelled("Last error", code) }
            if admin.cancellable {
                HairlineDivider()
                Button {
                    cancel()
                } label: {
                    Text(cancelling ? "Cancelling…" : "Cancel job")
                        .font(.system(size: FactMetrics.valueSize, weight: .semibold, design: .rounded))
                        .foregroundStyle(cancelling ? Palette.muted : Palette.accent)
                }
                .buttonStyle(.plain)
                .disabled(cancelling)
                .padding(.vertical, FactMetrics.rowPadding + 4)
            }
        }
        if let error { Text(error).foregroundStyle(Palette.muted).padding(.top, 8) }
    }

    private func labelled(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HairlineDivider()
            VStack(alignment: .leading, spacing: 3) {
                RowHeading(text: label)
                Text(value).font(.system(size: FactMetrics.valueSize, design: .rounded))
                    .foregroundStyle(Palette.onBg).fixedSize(horizontal: false, vertical: true)
            }
            .padding(.vertical, FactMetrics.rowPadding + 2)
            .accessibilityElement(children: .combine)
        }
    }

    static func time(_ ms: Int?) -> String? {
        guard let ms, ms > 0 else { return nil }
        return Date(timeIntervalSince1970: Double(ms) / 1000).formatted(date: .omitted, time: .shortened)
    }

    private func refresh() async {
        do {
            let loaded = try await model.requireAPI().enhancementWork(jobId: jobId)
            guard !Task.isCancelled else { return }
            work = loaded
            error = nil
        } catch {
            guard !Task.isCancelled else { return }
            if work == nil { self.error = (error as? LocalizedError)?.errorDescription ?? "Job unavailable" }
        }
    }

    private func cancel() {
        cancelling = true
        Task {
            do {
                try await model.requireAPI().cancelClusterJob(id: jobId)
                error = nil
            } catch {
                self.error = (error as? LocalizedError)?.errorDescription ?? "Couldn\u{2019}t cancel the job"
            }
            await refresh()
            cancelling = false
        }
    }
}
