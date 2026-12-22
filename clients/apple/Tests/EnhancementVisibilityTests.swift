import XCTest
@testable import plurx

/// The item window's labelled facts and Picture row, and the player's pending
/// enhancement status (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md). The wire
/// shapes come from the shared contract fixture, so Apple, Android and the web
/// read the same bytes.
final class EnhancementVisibilityTests: XCTestCase {
    private func fixtureObject() throws -> [String: Any] {
        let url = try XCTUnwrap(
            Bundle(for: EnhancementVisibilityTests.self).url(forResource: "native-api", withExtension: "json")
        )
        return try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
    }

    private func decode<T: Decodable>(_ type: T.Type, from object: Any) throws -> T {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(T.self, from: JSONSerialization.data(withJSONObject: object))
    }

    // MARK: - picture

    func testPictureResponseDecodesFromTheSharedFixture() throws {
        let root = try fixtureObject()
        let response = try decode(PlurxAPI.PictureResponse.self, from: try XCTUnwrap(root["picture_response"]))
        XCTAssertEqual(response.fileId, 9)
        let picture = try XCTUnwrap(response.picture)
        XCTAssertEqual(picture.now, "Dolby Vision 8.1")
        XCTAssertEqual(picture.next, "Full FEL after a title scan")
        XCTAssertEqual(picture.state, "can_prepare")
        XCTAssertTrue(picture.canPrepare)
        XCTAssertEqual(picture.dot, .canPrepare)
        XCTAssertTrue(picture.isShown)
        XCTAssertEqual(picture.stages.map(\.id), ["title_scan", "qualify_fel", "ready"])
        XCTAssertEqual(picture.stages.map(\.state), ["todo", "todo", "todo"])
        XCTAssertEqual(picture.stages.first?.detail, "Not queued")
        XCTAssertNil(picture.stages.first?.jobId)
        // The decision no longer carries a Picture row.
        XCTAssertNil((try XCTUnwrap(root["decision"]) as? [String: Any])?["picture"])
    }

    func testPictureHidesWhenNullAndNeverFailsTheResponse() throws {
        XCTAssertNil(try decode(PlurxAPI.PictureResponse.self, from: ["file_id": 9, "picture": NSNull()]).picture)
        XCTAssertNil(try decode(PlurxAPI.PictureResponse.self, from: ["file_id": 9]).picture)

        // A row this client cannot read costs the row, not the response.
        let garbled = try decode(PlurxAPI.PictureResponse.self, from: ["file_id": 9, "picture": "garbage"])
        XCTAssertEqual(garbled.picture?.isShown, false)

        let partial = try XCTUnwrap(decode(PlurxAPI.PictureResponse.self, from: [
            "file_id": 9,
            "picture": ["now": "HDR10", "stages": [["label": 3], ["id": "ready", "label": "Ready", "state": "done", "job_id": "j1"]]],
        ]).picture)
        XCTAssertTrue(partial.isShown)
        XCTAssertEqual(partial.state, "none")
        XCTAssertNil(partial.dot)
        XCTAssertEqual(partial.stages.last?.jobId, "j1")
    }

    func testPrepareRateLimitShowsTheServersMessage() {
        let response = HTTPURLResponse(url: URL(string: "https://x.test")!, statusCode: 429,
                                       httpVersion: nil, headerFields: nil)!
        let body = Data(#"{"code":"prepare_rate_limited","message":"Too many prepare requests; try again shortly."}"#.utf8)
        XCTAssertThrowsError(try PlurxAPI.check(response, data: body)) { error in
            XCTAssertEqual((error as? LocalizedError)?.errorDescription, "Too many prepare requests; try again shortly.")
            XCTAssertEqual((error as? APIError)?.refusalCode, "prepare_rate_limited")
        }
    }

    func testPictureStatusDotsFollowTheStates() {
        let dots = ["enhanced", "upgrades_in_play", "can_prepare", "preparing", "off_in_settings", "none"]
            .map { PictureOutlook(now: "x", state: $0).dot }
        XCTAssertEqual(dots, [.enhanced, .enhanced, .canPrepare, .preparing, .off, nil])
        XCTAssertFalse(PictureOutlook(now: "x", state: "preparing", action: nil).canPrepare)
        XCTAssertEqual(PictureRowView.marker("done"), .done)
        XCTAssertEqual(PictureRowView.marker("current"), .current)
        XCTAssertEqual(PictureRowView.marker("todo"), .todo)
    }

    // MARK: - enhancement_status

    func testControlEnhancementStatusDecodesFromTheSharedFixture() throws {
        let root = try fixtureObject()
        let status = try decode(EnhancementStatus.self, from: try XCTUnwrap(root["control_enhancement_status"]))
        let generation = "00000000-0000-0000-0000-000000000004"
        XCTAssertEqual(status.stage, "qualifying")
        XCTAssertEqual(status.reasonCode, "qualification_pending")
        XCTAssertEqual(status.blockingJob?.jobId, "0b7b2c5e-1f1a-4c3e-9a8f-6f1d2e3c4b5a")
        XCTAssertEqual(status.blockingJob?.fileId, 9)
        XCTAssertEqual(status.chipWord, "qualifying")
        XCTAssertTrue(status.matches(generation: generation))
        // Current generation only.
        XCTAssertFalse(status.matches(generation: "00000000-0000-0000-0000-000000000005"))
        XCTAssertFalse(status.matches(generation: nil))

        let steps = status.timeline()
        XCTAssertEqual(steps.map(\.label), ["First frame", "Qualifying", "Preparing", "Active"])
        XCTAssertEqual(steps.map(\.state), [.done, .current, .todo, .todo])
        XCTAssertEqual(steps[1].detail, "Waiting for the title scan")
        XCTAssertEqual(steps[1].jobId, "0b7b2c5e-1f1a-4c3e-9a8f-6f1d2e3c4b5a")
    }

    func testControlResponseCarriesEnhancementStatusAndToleratesGarbage() throws {
        let base: [String: Any] = [
            "protocol": "plurx-playback-control/1", "generation": "g", "control_epoch": 1,
            "accepted_sequence": 1, "action": ["type": "none"],
        ]
        var withStatus = base
        withStatus["enhancement_status"] = ["generation": "g", "stage": "preparing",
                                            "blocking": ["type": "slot_trial"]]
        let response = try decode(ControlResponse.self, from: withStatus)
        XCTAssertEqual(response.enhancementStatus?.chipWord, "preparing")
        XCTAssertEqual(response.enhancementStatus?.timeline()[2].detail,
                       "A short trial in a processing slot, not a job")
        XCTAssertNil(response.enhancementStatus?.blockingJob)

        var garbled = base
        garbled["enhancement_status"] = ["generation": 7, "stage": ["x"]]
        let tolerated = try decode(ControlResponse.self, from: garbled)
        XCTAssertEqual(tolerated.enhancementStatus?.matches(generation: "g"), false)
        XCTAssertNil(try decode(ControlResponse.self, from: base).enhancementStatus)
    }

    func testPendingChipShowsOnlyWhilePendingForTheCurrentGeneration() {
        let generation = "00000000-0000-0000-0000-000000000004"
        func status(_ stage: String, _ gen: String = generation) -> EnhancementStatus {
            EnhancementStatus(generation: gen, stage: stage)
        }
        let words = ["first_frame", "qualifying", "preparing"].map {
            PlayerView.pendingEnhancement(status($0), effectiveProcessing: nil, activeGeneration: generation)
                .map { PlayerView.pendingEnhancementBadge($0).mark }
        }
        XCTAssertEqual(words, ["Enhancement · starting", "Enhancement · qualifying", "Enhancement · preparing"])

        // Declined is not pending; another generation is stale.
        XCTAssertNil(PlayerView.pendingEnhancement(status("declined"), effectiveProcessing: nil, activeGeneration: generation))
        XCTAssertNil(PlayerView.pendingEnhancement(status("qualifying", "old"), effectiveProcessing: nil, activeGeneration: generation))
        XCTAssertNil(PlayerView.pendingEnhancement(nil, effectiveProcessing: nil, activeGeneration: generation))

        // A current effective_processing report ends the pending stage.
        let report = EffectiveProcessingReport(
            generation: generation, hdr10Enhanced: true, felContributed: true, appliedOperations: [])
        XCTAssertNil(PlayerView.pendingEnhancement(status("qualifying"), effectiveProcessing: report, activeGeneration: generation))
    }

    func testReasonMustBeBoundedPlainText() {
        let generation = "g"
        XCTAssertTrue(EnhancementStatus(generation: generation, stage: "qualifying", reason: "waiting")
            .matches(generation: generation))
        XCTAssertFalse(EnhancementStatus(generation: generation, stage: "qualifying", reason: "  ")
            .matches(generation: generation))
        XCTAssertFalse(EnhancementStatus(generation: generation, stage: "qualifying", reason: "a\nb")
            .matches(generation: generation))
        XCTAssertFalse(EnhancementStatus(generation: generation, stage: "qualifying",
                                         reason: String(repeating: "x", count: 513)).matches(generation: generation))
    }

    // MARK: - labelled facts

    func testFixtureFileBecomesLabelledFactsNeverJoinedStrings() throws {
        let root = try fixtureObject()
        let detail = try XCTUnwrap(root["item_detail"] as? [String: Any])
        let files = try XCTUnwrap(detail["files"] as? [[String: Any]])
        let file = try decode(MediaFile.self, from: files[0])
        let rows = TrackFacts.mediaFactRows(file)

        XCTAssertEqual(rows.map(\.label), ["Video", "Dolby Vision", "File"])
        XCTAssertEqual(rows[0].facts.map { [$0.value, $0.label] }, [
            ["HEVC", "codec"], ["3840×2160", "4K"], ["10-bit", "depth"], ["24 Mb/s", "bitrate"],
        ])
        XCTAssertEqual(rows[1].facts.map { [$0.value, $0.label] }, [
            ["Profile 7", "profile"], ["Dual layer", "layers"], ["FEL", "full enhancement"],
            ["HDR10", "base layer"], ["6", "level"],
        ])
        XCTAssertEqual(rows[1].facts.first?.emphasis, .dolbyVision)
        XCTAssertEqual(rows[2].facts.map { [$0.value, $0.label] }, [
            ["MKV", "container"], ["1.0 MB", "size"], ["45m", "duration"], ["contract.mkv", "filename"],
        ])
        XCTAssertEqual(rows[2].facts.last?.emphasis, .wide)
        for fact in rows.flatMap(\.facts) {
            XCTAssertFalse(fact.value.contains(" · "), "\(fact.value) is a joined string")
        }
    }

    func testDolbyVisionLayerAndEnhancementKinds() {
        func facts(_ el: Bool?, _ kind: String?, base: Int? = nil) -> [String] {
            let file = MediaFile(id: 1, dvProfile: 8, dvLevel: 9, dvBlCompatId: base, dvElPresent: el, dvElKind: kind)
            return TrackFacts.dolbyVisionFacts(file)?.map(\.value) ?? []
        }
        XCTAssertEqual(facts(true, "mel"), ["Profile 8", "Dual layer", "MEL", "9"])
        XCTAssertEqual(facts(true, nil), ["Profile 8", "Dual layer", "Not yet scanned", "9"])
        XCTAssertEqual(facts(false, nil, base: 1), ["Profile 8", "Single layer", "HDR10", "9"])
        XCTAssertEqual(facts(nil, nil, base: 4), ["Profile 8", "Single layer", "HLG", "9"])
        XCTAssertNil(TrackFacts.dolbyVisionFacts(MediaFile(id: 1)))
    }

    func testNonDolbyVisionHdrNamesItsRangeInTheVideoRow() {
        func range(_ hdr: String?, format: String? = nil) -> String? {
            TrackFacts.videoFacts(MediaFile(id: 1, hdr: hdr, hdrFormat: format))
                .first { $0.label == "dynamic range" }?.value
        }
        XCTAssertEqual(range("hdr10"), "HDR10")
        XCTAssertEqual(range("hdr10plus"), "HDR10+")
        XCTAssertEqual(range("hlg"), "HLG")
        XCTAssertNil(range("sdr"))
        XCTAssertNil(range(nil))
        // A Dolby Vision source says so in its own row, not here.
        let dv = MediaFile(id: 1, hdr: "dolby_vision", dvProfile: 5)
        XCTAssertNil(TrackFacts.videoFacts(dv).first { $0.label == "dynamic range" })
        // Unknown values are left out, not shown as dashes.
        XCTAssertEqual(TrackFacts.mediaFactRows(MediaFile(id: 1)), [])
    }

    // MARK: - job view

    func testEnhancementWorkDecodesTheViewerAndAdminShapes() throws {
        var sample: [String: Any] = [
            "job_id": "0b7b2c5e-1f1a-4c3e-9a8f-6f1d2e3c4b5a", "title": "Dolby Vision title scan",
            "state": "running", "item": ["id": 3, "title": "The Contract"], "file_id": 9,
            "stages": [
                ["id": "requested", "label": "Requested", "state": "done", "at_ms": 1_700_000_000_000],
                ["id": "running", "label": "Running", "state": "current", "detail": "On node-a"],
                ["id": "recorded", "label": "Recorded", "state": "todo"],
            ],
            "unlocks": "Full FEL on supported displays", "fallback": "Plays as Profile 8.1",
            "admin": NSNull(),
        ]
        let viewer = try decode(EnhancementWork.self, from: sample)
        XCTAssertNil(viewer.admin)
        XCTAssertTrue(viewer.isLive)
        XCTAssertEqual(viewer.item?.title, "The Contract")
        XCTAssertEqual(viewer.stages.map(\.state), ["done", "current", "todo"])
        XCTAssertEqual(viewer.stages[0].atMs, 1_700_000_000_000)
        XCTAssertEqual(viewer.fallback, "Plays as Profile 8.1")

        sample["state"] = "succeeded"
        sample["admin"] = ["node_id": NSNull(), "last_error_code": "io", "cancellable": true]
        let admin = try decode(EnhancementWork.self, from: sample)
        XCTAssertNil(admin.admin?.prioritizable)
        sample["admin"] = ["cancellable": true, "prioritizable": true]
        XCTAssertEqual(try decode(EnhancementWork.self, from: sample).admin?.prioritizable, true)
        XCTAssertFalse(admin.isLive)
        XCTAssertEqual(admin.admin?.lastErrorCode, "io")
        XCTAssertNil(admin.admin?.nodeId)
        XCTAssertEqual(admin.admin?.cancellable, true)
    }
}
