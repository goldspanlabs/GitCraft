import XCTest
@testable import GitCraft

/// Holds one review's load back until it is released.
private final class LoadGate: @unchecked Sendable {
    let started = DispatchSemaphore(value: 0)
    let release = DispatchSemaphore(value: 0)
}

private final class Count: @unchecked Sendable {
    private let lock = NSLock()
    private var reads = 0
    var value: Int { lock.withLock { reads } }
    func add() { lock.withLock { reads += 1 } }
}

@MainActor
final class ReviewTabModelTests: XCTestCase {
    private var root: URL!
    private var repo: URL!
    private var session: RepoSession!
    private let suite = "review-tab-\(UUID().uuidString)"
    private var defaults: UserDefaults!

    private let main = ReviewRefChoice(name: "main", kind: .local)
    private let topic = ReviewRefChoice(name: "topic", kind: .local)
    private let other = ReviewRefChoice(name: "other", kind: .local)

    private static let repoTemplate = CachedRepoTemplate("review-tab-repo") { url in
        try makeTestRepository(at: url)
        for (branch, file) in [("topic", "b.txt"), ("other", "c.txt")] {
            try git(["switch", "-c", branch, "main"], in: url)
            try "\(branch)\n".write(to: url.appendingPathComponent(file), atomically: true, encoding: .utf8)
            try git(["add", file], in: url)
            try git(["commit", "-m", branch], in: url)
        }
        try git(["switch", "main"], in: url)
    }

    override func setUpWithError() throws {
        root = temporaryFolderURL("review-tab")
        repo = try Self.repoTemplate.clone(to: root.appendingPathComponent("repo", isDirectory: true))
        session = try RepoSession(path: repo.path)
        defaults = UserDefaults(suiteName: suite)
    }

    override func tearDownWithError() throws {
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: root)
    }

    @discardableResult
    private func create(_ branch: ReviewRefChoice) throws -> Review {
        // Later than the last one, so that which is newest is never a tie.
        Thread.sleep(forTimeInterval: 0.01)
        return try session.createReview(
            branch: branch, base: main,
            settings: ReviewSettings(
                agent: ReviewAgent(
                    adapter: "claude_code", profileId: nil, model: nil, effort: nil, depth: .standard),
                focus: ReviewFocusToggles(security: false, tests: false, api: false, scope: false),
                contextText: ""))
    }

    private func tabModel(loader: ReviewTabModel.Loader? = nil) -> ReviewTabModel {
        ReviewTabModel(session: session, defaults: defaults, loader: loader)
    }

    private func gated(_ id: String, _ gate: LoadGate) -> ReviewTabModel.Loader {
        { session, asked in
            if asked == id {
                gate.started.signal()
                gate.release.wait()
            }
            return try session.reviewView(reviewId: asked)
        }
    }

    private func loadedID(_ model: ReviewTabModel) -> String? {
        guard case let .loaded(view) = model.content else { return nil }
        return view.detail.review.id
    }

    private func counting(_ count: Count) -> ReviewTabModel.Loader {
        { session, id in
            count.add()
            return try session.reviewView(reviewId: id)
        }
    }

    func testAnUnchangedReviewIsNotReadAgain() async throws {
        try create(topic)
        let count = Count()
        let model = tabModel(loader: counting(count))
        model.isSelected = true
        await model.reload(branchTips: ["refs/heads/topic": "a"])

        await model.reload(branchTips: ["refs/heads/topic": "a"])
        await model.reload()

        XCTAssertEqual(count.value, 1)
        await model.reload(force: true)
        XCTAssertEqual(count.value, 2)
    }

    func testAChangedReviewOrBranchIsReadAgain() async throws {
        let review = try create(topic)
        let count = Count()
        let model = tabModel(loader: counting(count))
        model.isSelected = true
        await model.reload(branchTips: ["refs/heads/topic": "a"])

        await model.reload(branchTips: ["refs/heads/topic": "b"])
        XCTAssertEqual(count.value, 2, "the branch moved")

        await model.reload(branchTips: [:])
        XCTAssertEqual(count.value, 3, "the branch is gone")

        Thread.sleep(forTimeInterval: 0.01)
        _ = try session.addReviewComment(
            reviewId: review.id,
            comment: NewReviewComment(path: "b.txt", lineStart: 1, lineEnd: 1, body: "Look"))
        await model.reload()
        XCTAssertEqual(count.value, 4, "the review changed")
    }

    func testRefreshesWhileReadingCoalesce() async throws {
        try create(topic)
        let count = Count()
        let gate = LoadGate()
        let model = tabModel { session, id in
            count.add()
            if count.value == 1 {
                gate.started.signal()
                gate.release.wait()
            }
            return try session.reviewView(reviewId: id)
        }
        model.isSelected = true
        let first = Task { await model.reload(branchTips: ["refs/heads/topic": "a"]) }
        await Task.detached { gate.started.wait() }.value

        let more = ["b", "c", "d"].map { tip in
            Task { await model.reload(branchTips: ["refs/heads/topic": tip]) }
        }
        for _ in 0..<10 { await Task.yield() }
        gate.release.signal()
        await first.value
        for task in more { await task.value }

        XCTAssertEqual(count.value, 2)
    }

    func testAnEqualListPublishesNothing() async throws {
        try create(topic)
        let model = tabModel()
        model.isSelected = true
        await model.reload()
        var changes = 0
        let watching = model.objectWillChange.sink { changes += 1 }
        defer { watching.cancel() }

        await model.reload()

        XCTAssertEqual(changes, 0)
    }

    /// A review worktree with no run behind it, as a crash leaves one.
    private func leftBehind(_ name: String) throws -> URL {
        let folder = URL(fileURLWithPath: session.commonDir())
            .appendingPathComponent("gitcraft/worktrees/\(name)", isDirectory: true)
        try FileManager.default.createDirectory(
            at: folder.deletingLastPathComponent(), withIntermediateDirectories: true)
        try git(["worktree", "add", "-q", "--detach", folder.path, "topic"], in: repo)
        return folder
    }

    func testALeftOverCopyIsListedAndRemovedOnlyWhenAsked() async throws {
        try create(topic)
        let first = try leftBehind("run-one")
        let model = tabModel()
        await model.reload()
        XCTAssertEqual(model.leftovers.map(\.runId), ["run-one"])
        XCTAssertTrue(FileManager.default.fileExists(atPath: first.path))

        model.askToRemoveLeftovers()
        // Left behind after the question was put, so not part of it.
        let second = try leftBehind("run-two")
        await model.removeLeftovers(try XCTUnwrap(model.leftoversAsked).map(\.runId))

        XCTAssertFalse(FileManager.default.fileExists(atPath: first.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: second.path))
        XCTAssertEqual(model.leftovers.map(\.runId), ["run-two"])
        XCTAssertNil(model.failure)
    }

    func testACopyThatCannotBeRemovedSaysWhy() async throws {
        try create(topic)
        let model = tabModel()
        await model.reload()

        await model.removeLeftovers(["not-there"])

        XCTAssertNotNil(model.failure)
    }

    func testAHiddenFileIsNotLeftSelected() async throws {
        try git(["switch", "topic"], in: repo)
        try "z\n".write(to: repo.appendingPathComponent("z.txt"), atomically: true, encoding: .utf8)
        try git(["add", "z.txt"], in: repo)
        try git(["commit", "-m", "z"], in: repo)
        try git(["switch", "main"], in: repo)
        let review = try create(topic)
        let model = tabModel()
        model.isSelected = true
        await model.reload()
        XCTAssertEqual(model.selectedPath, "b.txt")

        _ = try session.addReviewComment(
            reviewId: review.id,
            comment: NewReviewComment(path: "z.txt", lineStart: 1, lineEnd: 1, body: "Look"))
        await model.reload(force: true)

        XCTAssertEqual(model.selectedPath, "z.txt")
    }

    func testTheListIsNeverSeenWithoutAShownReview() async throws {
        try create(topic)
        let model = tabModel()
        var shownWhenListed: [Bool] = []
        // A published list says so as it changes. What shows is looked at in the next step.
        let watching = model.$summaries.dropFirst().sink { _ in
            DispatchQueue.main.async { shownWhenListed.append(model.shownID != nil) }
        }
        defer { watching.cancel() }

        await model.reload()
        try await Task.sleep(nanoseconds: 100_000_000)

        XCTAssertEqual(shownWhenListed, [true])
    }

    private func scope(_ checkout: String, on branch: String?) -> ReviewScope {
        ReviewScope(checkout: checkout, branch: branch)
    }

    func testEachWorkspaceShowsOnlyTheReviewOfItsBranch() async throws {
        let onTopic = try create(topic)
        let onOther = try create(other)
        let model = tabModel()
        model.setScope(scope("/a", on: "topic"))
        await model.reload()
        XCTAssertEqual(model.summaries.map(\.id), [onTopic.id])
        XCTAssertEqual(model.shownID, onTopic.id)
        XCTAssertEqual(Set(model.allSummaries.map(\.id)), [onTopic.id, onOther.id])

        // Switching to another workspace on another branch shows that branch's review.
        model.setScope(scope("/b", on: "other"))
        XCTAssertEqual(model.summaries.map(\.id), [onOther.id], "at once")
        XCTAssertEqual(model.shownID, onOther.id)

        // Switching branches inside the same workspace hides the previous branch's review.
        model.setScope(scope("/a", on: "main"))
        XCTAssertFalse(model.hasReviews)
        XCTAssertNil(model.shownID)

        // Detached workspace shows nothing.
        model.setScope(scope("/c", on: nil))
        XCTAssertFalse(model.hasReviews)
        XCTAssertNil(model.shownID)
    }

    func testAReviewOpenedForAnotherBranchStaysWithItsWorkspaceAndBranch() async throws {
        let review = try create(other)
        let model = tabModel()
        model.setScope(scope("/b", on: "main"))
        await model.reload()
        XCTAssertFalse(model.hasReviews, "not shown until opened in this workspace")

        model.claim(review.id)
        XCTAssertEqual(model.shownID, review.id)

        // Another workspace does not see it.
        model.setScope(scope("/a", on: "topic"))
        XCTAssertFalse(model.hasReviews)

        // Switching branches in the same workspace hides it too.
        model.setScope(scope("/b", on: "topic"))
        XCTAssertFalse(model.hasReviews)

        // Checking the reviewed branch out in a workspace shows it there and preserves its origin.
        model.setScope(scope("/c", on: "other"))
        XCTAssertEqual(model.shownID, review.id)
        model.claim(review.id)

        // Returning to the originating workspace and branch remembers it across reload.
        let again = tabModel()
        again.setScope(scope("/b", on: "main"))
        await again.reload()
        XCTAssertEqual(again.shownID, review.id, "remembered")

        await again.delete(review.id)
        let origins = defaults.dictionary(forKey: ReviewTabModel.originsKey)?[session.commonDir()]
        XCTAssertNil(origins, "a deleted review's origin is forgotten")
    }

    func testChangingScopeAdvancesNavigation() {
        let model = tabModel()
        let before = model.navigation

        model.setScope(scope("/a", on: "topic"))
        let afterFirst = model.navigation
        XCTAssertGreaterThan(afterFirst, before)

        model.setScope(scope("/a", on: "topic"))
        XCTAssertEqual(model.navigation, afterFirst, "unchanged scope does not advance navigation")

        model.setScope(scope("/b", on: "main"))
        XCTAssertGreaterThan(model.navigation, afterFirst)
    }

    func testUnclaimedProblemReviewRemainsVisibleInScopedTab() async throws {
        let review = try create(topic)
        let file = URL(fileURLWithPath: session.commonDir())
            .appendingPathComponent("gitcraft/reviews/\(review.id)/review.json")
        try Data("{".utf8).write(to: file)

        let model = tabModel()
        model.setScope(scope("/a", on: "main"))
        await model.reload()

        XCTAssertTrue(model.hasReviews)
        XCTAssertEqual(model.summaries.map(\.id), [review.id])
        XCTAssertNotNil(model.summaries.first?.problem)
    }

    func testNoReviewsMeansNoTab() async {
        let model = tabModel()
        model.isSelected = true

        await model.reload()

        XCTAssertFalse(model.hasReviews)
        XCTAssertNil(model.shownID)
        XCTAssertEqual(model.content, .none)
        XCTAssertFalse(model.isSelected)
    }

    func testTheNewestShowsUntilOneIsChosenAndTheChoiceIsRemembered() async throws {
        let first = try create(topic)
        let second = try create(other)
        let model = tabModel()
        await model.reload()
        XCTAssertEqual(model.shownID, second.id)

        await model.show(first.id)
        await model.reload()
        XCTAssertEqual(model.shownID, first.id)

        let again = tabModel()
        await again.reload()
        XCTAssertEqual(again.shownID, first.id)
    }

    func testTheDiffIsReadOnlyWhileTheTabIsSelected() async throws {
        let review = try create(topic)
        let model = tabModel()
        await model.reload()
        XCTAssertTrue(model.hasReviews)
        XCTAssertEqual(model.content, .none)

        model.isSelected = true
        await model.load()

        XCTAssertEqual(loadedID(model), review.id)
        XCTAssertEqual(model.selectedPath, "b.txt")
    }

    func testALateLoadOfAnotherReviewIsDropped() async throws {
        let first = try create(topic)
        let second = try create(other)
        let gate = LoadGate()
        let model = tabModel(loader: gated(first.id, gate))
        await model.reload()
        model.isSelected = true

        let slow = Task { await model.show(first.id) }
        await Task.detached { gate.started.wait() }.value
        await model.show(second.id)
        gate.release.signal()
        await slow.value

        XCTAssertEqual(model.shownID, second.id)
        XCTAssertEqual(loadedID(model), second.id)
        XCTAssertEqual(model.selectedPath, "c.txt")
    }

    func testALateLoadFromAnOldCheckoutIsDropped() async throws {
        let review = try create(topic)
        let gate = LoadGate()
        let model = tabModel(loader: gated(review.id, gate))
        await model.reload()
        model.isSelected = true

        let slow = Task { await model.load() }
        await Task.detached { gate.started.wait() }.value
        model.attach(try RepoSession(path: repo.path))
        gate.release.signal()
        await slow.value

        XCTAssertNil(loadedID(model))
    }

    func testDeletingTheShownReviewShowsAnotherAndTheLastRemovesTheTab() async throws {
        let first = try create(topic)
        let second = try create(other)
        let model = tabModel()
        await model.reload()
        model.isSelected = true
        await model.load()

        await model.delete(second.id)

        XCTAssertEqual(model.shownID, first.id)
        XCTAssertEqual(loadedID(model), first.id)

        await model.delete(first.id)

        XCTAssertFalse(model.hasReviews)
        XCTAssertFalse(model.isSelected)
        XCTAssertEqual(model.content, .none)
        XCTAssertNil(model.failure)
    }

    func testTheQuestionToDeleteKeepsNamingTheReviewItWasAskedAbout() async throws {
        let first = try create(topic)
        let second = try create(other)
        let model = tabModel()
        await model.reload()

        model.askToDelete()
        XCTAssertEqual(model.pendingDelete?.id, second.id)
        // Deleted elsewhere while the question is open, so another review now shows.
        try session.deleteReview(reviewId: second.id)
        await model.reload()

        XCTAssertEqual(model.shownID, first.id)
        XCTAssertEqual(model.pendingDelete?.id, second.id)
        XCTAssertEqual(model.pendingDelete?.branch, "other")
    }

    func testADeleteThatFailsSaysWhy() async throws {
        try create(topic)
        let model = tabModel()
        await model.reload()

        await model.delete("not-a-review")

        XCTAssertNotNil(model.failure)
        XCTAssertTrue(model.hasReviews)
    }

    func testAReviewDeletedElsewhereIsLetGoOnReload() async throws {
        let first = try create(topic)
        let second = try create(other)
        let model = tabModel()
        await model.reload()
        model.isSelected = true
        await model.load()

        try session.deleteReview(reviewId: second.id)
        await model.reload()
        XCTAssertEqual(loadedID(model), first.id)

        try session.deleteReview(reviewId: first.id)
        await model.reload()
        XCTAssertFalse(model.hasReviews)
        XCTAssertFalse(model.isSelected)
    }

    func testADamagedReviewSaysWhyAndCanBeDeleted() async throws {
        let review = try create(topic)
        let file = URL(fileURLWithPath: session.commonDir())
            .appendingPathComponent("gitcraft/reviews/\(review.id)/review.json")
        try Data("{".utf8).write(to: file)
        let model = tabModel()
        model.isSelected = true

        await model.reload()

        XCTAssertEqual(model.shownID, review.id)
        guard case let .unreadable(why) = model.content else { return XCTFail("unreadable") }
        XCTAssertTrue(why.hasPrefix("This review can't be read"), why)

        await model.delete(review.id)
        XCTAssertFalse(model.hasReviews)
    }

    func testABranchFindsOnlyItsOwnKindOfReviewAndTheNewest() async throws {
        try create(topic)
        let newer = try create(topic)
        try git(["update-ref", "refs/remotes/origin/other", "other"], in: repo)
        let remote = try create(ReviewRefChoice(name: "origin/other", kind: .remote))
        let model = tabModel()

        let found = await model.reviewID(for: topic)
        let foundRemote = await model.reviewID(for: ReviewRefChoice(name: "origin/other", kind: .remote))
        let localOfRemote = await model.reviewID(for: other)
        let wrongKind = await model.reviewID(for: ReviewRefChoice(name: "topic", kind: .remote))

        XCTAssertEqual(found, newer.id)
        XCTAssertEqual(foundRemote, remote.id)
        XCTAssertNil(localOfRemote)
        XCTAssertNil(wrongKind)
    }

    func testTheSelectedFileIsKeptWhileItExists() async throws {
        try git(["switch", "topic"], in: repo)
        try "z\n".write(to: repo.appendingPathComponent("z.txt"), atomically: true, encoding: .utf8)
        try git(["add", "z.txt"], in: repo)
        try git(["commit", "-m", "z"], in: repo)
        try git(["switch", "main"], in: repo)
        try create(topic)
        let model = tabModel()
        model.isSelected = true
        await model.reload()
        model.selectedPath = "z.txt"

        await model.reload()
        XCTAssertEqual(model.selectedPath, "z.txt")

        model.selectedPath = "gone.txt"
        await model.reload(force: true)
        XCTAssertEqual(model.selectedPath, "b.txt")
    }

    // MARK: - resolving

    /// A selected tab showing a review of `topic` with one open comment on `b.txt`.
    private func commented() async throws -> (ReviewTabModel, Review, ReviewComment) {
        let review = try create(topic)
        let comment = try session.addReviewComment(
            reviewId: review.id,
            comment: NewReviewComment(path: "b.txt", lineStart: 1, lineEnd: 1, body: "Check this"))
        let model = tabModel()
        model.isSelected = true
        await model.reload()
        return (model, review, comment)
    }

    private func shownComment(_ model: ReviewTabModel) -> ReviewComment? {
        guard case let .loaded(view) = model.content else { return nil }
        return view.detail.comments.first
    }

    /// Runs `body` while nothing can be written into the review's folder.
    private func whileUnwritable(_ review: Review, _ body: () async throws -> Void) async throws {
        let folder = URL(fileURLWithPath: session.commonDir())
            .appendingPathComponent("gitcraft/reviews/\(review.id)", isDirectory: true)
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: folder.path)
        defer {
            try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: folder.path)
        }
        try await body()
    }

    func testResolvingSavesAndShowsAtOnce() async throws {
        let (model, _, comment) = try await commented()

        let resolved = await model.setStatus(.resolved, of: comment.id)

        XCTAssertTrue(resolved)
        XCTAssertEqual(shownComment(model)?.status, .resolved)
        XCTAssertEqual(shownComment(model)?.resolvedBy, .user)
        guard case let .loaded(view) = model.content else { return XCTFail("not loaded") }
        let file = view.files.first { $0.path == "b.txt" }
        XCTAssertEqual(file?.openComments, 0)
        XCTAssertEqual(file?.totalComments, 1)
        XCTAssertEqual(model.changing, [])

        let reopened = await model.setStatus(.open, of: comment.id)

        XCTAssertTrue(reopened)
        XCTAssertEqual(shownComment(model)?.status, .open)
        guard case let .loaded(again) = model.content else { return XCTFail("not loaded") }
        XCTAssertEqual(again.files.first { $0.path == "b.txt" }?.openComments, 1)
    }

    func testAChangeThatCannotBeSavedSaysWhy() async throws {
        let (model, review, comment) = try await commented()

        try await whileUnwritable(review) {
            let saved = await model.setStatus(.resolved, of: comment.id)

            XCTAssertFalse(saved)
            XCTAssertNotNil(model.failure)
            XCTAssertEqual(shownComment(model)?.status, .open)
            XCTAssertEqual(model.changing, [])
        }
    }

    func testASecondPressWhileSavingDoesNothing() async throws {
        let (model, _, comment) = try await commented()

        async let first = model.setStatus(.resolved, of: comment.id)
        async let second = model.setStatus(.resolved, of: comment.id)
        let results = await [first, second]

        XCTAssertEqual(results.filter { $0 }.count, 1)
        XCTAssertNil(model.failure)
        XCTAssertEqual(shownComment(model)?.status, .resolved)
    }

    func testAFailureDoesNotShowOnAnotherReview() async throws {
        try create(other)
        let (model, review, comment) = try await commented()
        let another = try XCTUnwrap(model.summaries.first { $0.id != review.id })
        await model.show(review.id)

        try await whileUnwritable(review) {
            let saving = Task { await model.setStatus(.resolved, of: comment.id) }
            // Let it start, so that the other review is chosen while it saves.
            while model.changing.isEmpty { await Task.yield() }
            await model.show(another.id)
            let saved = await saving.value

            XCTAssertFalse(saved)
            XCTAssertNil(model.failure)
        }
    }

    // MARK: - copying

    private final class Copied {
        var texts: [String] = []
    }

    private func copying(_ copied: Copied, for duration: Duration = .seconds(60)) async throws
        -> (ReviewTabModel, Review, ReviewComment)
    {
        let review = try create(topic)
        let comment = try session.addReviewComment(
            reviewId: review.id,
            comment: NewReviewComment(path: "b.txt", lineStart: 1, lineEnd: 1, body: "Still open"))
        let model = ReviewTabModel(
            session: session, defaults: defaults, copy: { copied.texts.append($0) }, copiedFor: duration)
        await model.reload()
        return (model, review, comment)
    }

    func testCopyingGivesTheOpenCommentsOnly() async throws {
        let copied = Copied()
        let (model, review, _) = try await copying(copied)
        let done = try session.addReviewComment(
            reviewId: review.id,
            comment: NewReviewComment(path: "b.txt", lineStart: 1, lineEnd: 1, body: "Dealt with"))
        await model.setStatus(.resolved, of: done.id)

        await model.copyPrompt()

        XCTAssertEqual(copied.texts.count, 1)
        XCTAssertTrue(copied.texts[0].contains("Still open"))
        XCTAssertFalse(copied.texts[0].contains("Dealt with"))
        XCTAssertEqual(model.copiedID, review.id)
    }

    func testCopiedIsSaidForAWhile() async throws {
        let (model, _, _) = try await copying(Copied(), for: .milliseconds(20))

        await model.copyPrompt()
        try await Task.sleep(for: .milliseconds(300))

        XCTAssertNil(model.copiedID)
    }

    func testACopyThatFailsCopiesNothingAndSaysWhy() async throws {
        let copied = Copied()
        let (model, review, _) = try await copying(copied)
        let comments = URL(fileURLWithPath: session.commonDir())
            .appendingPathComponent("gitcraft/reviews/\(review.id)/comments.json")
        await model.copyPrompt()
        try "not json".write(to: comments, atomically: true, encoding: .utf8)

        await model.copyPrompt()

        XCTAssertEqual(copied.texts.count, 1, "only the copy that worked")
        XCTAssertNotNil(model.failure)
        XCTAssertNil(model.copiedID)
    }

    func testACopyWaitsForAChangeBeingSaved() async throws {
        let copied = Copied()
        let (_, _, comment) = try await copying(copied)
        let gate = LoadGate()
        let model = ReviewTabModel(
            session: session, defaults: defaults,
            saver: { session, review, comment, status in
                gate.started.signal()
                gate.release.wait()
                _ = try session.setReviewCommentStatus(reviewId: review, commentId: comment, status: status)
            },
            copy: { copied.texts.append($0) })
        await model.reload()

        let saving = Task { await model.setStatus(.resolved, of: comment.id) }
        await Task.detached { gate.started.wait() }.value
        let copyingNow = Task { await model.copyPrompt() }
        // Long enough for a copy that does not wait to be done.
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertEqual(copied.texts, [])
        gate.release.signal()
        _ = await saving.value
        await copyingNow.value

        XCTAssertEqual(copied.texts.count, 1)
        XCTAssertFalse(copied.texts.first?.contains("Still open") ?? true)
    }

    func testAnEarlierCopyDoesNotOverwriteALaterOne() async throws {
        let first = try create(other)
        let second = try create(topic)
        let gate = LoadGate()
        let copied = Copied()
        let model = ReviewTabModel(
            session: session, defaults: defaults,
            exporter: { _, review in
                if review == first.id {
                    gate.started.signal()
                    gate.release.wait()
                }
                return review
            },
            copy: { copied.texts.append($0) })
        await model.reload()
        await model.show(first.id)

        let earlier = Task { await model.copyPrompt() }
        await Task.detached { gate.started.wait() }.value
        await model.show(second.id)
        await model.copyPrompt()
        gate.release.signal()
        await earlier.value

        XCTAssertEqual(copied.texts, [second.id])
        XCTAssertEqual(model.copiedID, second.id)
    }

    // MARK: - replying

    private func said(_ review: Review) throws -> [String] {
        try session.readReview(reviewId: review.id).conversation.messages.map(\.text)
    }

    func testPostingSavesTheReplyAndClearsTheDraft() async throws {
        let (model, review, comment) = try await commented()
        model.draft(for: comment.id).text = "Why?"

        let id = await model.post(comment.id)

        XCTAssertNotNil(id)
        XCTAssertEqual(try said(review), ["Why?"])
        XCTAssertEqual(model.draft(for: comment.id).text, "")
        guard case let .loaded(view) = model.content else { return XCTFail("not loaded") }
        XCTAssertEqual(view.detail.conversation.messages.map(\.id), [id])
        XCTAssertEqual(model.posting, [])
    }

    func testABlankReplyIsNotPosted() async throws {
        let (model, review, comment) = try await commented()
        model.draft(for: comment.id).text = " \n "

        let id = await model.post(comment.id)

        XCTAssertNil(id)
        XCTAssertEqual(try said(review), [])
        XCTAssertNil(model.failure)
    }

    func testAReplyThatCannotBeSavedStaysInTheBox() async throws {
        let (model, review, comment) = try await commented()
        model.draft(for: comment.id).text = "Why?"

        try await whileUnwritable(review) {
            let id = await model.post(comment.id)

            XCTAssertNil(id)
        }

        XCTAssertNotNil(model.failure)
        XCTAssertEqual(model.draft(for: comment.id).text, "Why?")
        XCTAssertEqual(model.posting, [])
    }

    func testPostingTwiceMakesOneMessage() async throws {
        let (model, review, comment) = try await commented()
        model.draft(for: comment.id).text = "Why?"

        async let first = model.post(comment.id)
        async let second = model.post(comment.id)
        let ids = await [first, second]

        XCTAssertEqual(ids.compactMap { $0 }.count, 1)
        XCTAssertEqual(try said(review), ["Why?"])
    }

    func testADraftSurvivesSwitchingReviews() async throws {
        try create(other)
        let (model, review, comment) = try await commented()
        await model.show(review.id)
        let draft = model.draft(for: comment.id)
        draft.text = "Half typed"

        await model.show(try XCTUnwrap(model.summaries.first { $0.id != review.id }).id)
        await model.show(review.id)
        await model.reload(force: true)

        XCTAssertTrue(model.draft(for: comment.id) === draft)
        XCTAssertEqual(draft.text, "Half typed")
    }

    func testAFailedPostDoesNotShowOnAnotherReview() async throws {
        try create(other)
        let (model, review, comment) = try await commented()
        let another = try XCTUnwrap(model.summaries.first { $0.id != review.id })
        await model.show(review.id)
        model.draft(for: comment.id).text = "Why?"

        try await whileUnwritable(review) {
            let posting = Task { await model.post(comment.id) }
            while model.posting.isEmpty { await Task.yield() }
            await model.show(another.id)
            let id = await posting.value

            XCTAssertNil(id)
            XCTAssertNil(model.failure)
        }
    }
}
