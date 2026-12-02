import XCTest
@testable import GitCraft

final class ReviewPreferencesTests: XCTestCase {
    private let suite = "review-preferences-\(UUID().uuidString)"
    private var defaults: UserDefaults!

    override func setUp() {
        defaults = UserDefaults(suiteName: suite)
    }

    override func tearDown() {
        defaults.removePersistentDomain(forName: suite)
    }

    private let topic = ReviewRefChoice(name: "topic", kind: .local)
    private let main = ReviewRefChoice(name: "main", kind: .local)
    private let develop = ReviewRefChoice(name: "develop", kind: .local)

    private func candidate(_ choice: ReviewRefChoice, disabled: String? = nil) -> ReviewBaseCandidate {
        ReviewBaseCandidate(choice: choice, disabledReason: disabled)
    }

    func testRemembersABasePerRepositoryAndBranch() {
        let preferences = ReviewPreferences(repository: "/work/one", defaults: defaults)

        preferences.remember(base: develop, for: topic)

        XCTAssertEqual(preferences.base(for: topic), develop)
        XCTAssertNil(ReviewPreferences(repository: "/work/two", defaults: defaults).base(for: topic))
        XCTAssertNil(preferences.base(for: ReviewRefChoice(name: "other", kind: .local)))
        XCTAssertNil(preferences.base(for: ReviewRefChoice(name: "topic", kind: .remote)))
    }

    func testTheKindOfTheBaseIsKept() {
        let preferences = ReviewPreferences(repository: "/work/one", defaults: defaults)
        let tag = ReviewRefChoice(name: "v1.0", kind: .tag)

        preferences.remember(base: tag, for: topic)

        XCTAssertEqual(preferences.base(for: topic), tag)
    }

    func testTheRememberedBaseWinsWhenItCanStillBeChosen() {
        XCTAssertEqual(
            ReviewPreferences.initialBase(
                remembered: develop, candidates: [candidate(main), candidate(develop)], suggested: main),
            develop)
    }

    func testADeletedOrDisabledRememberedBaseGivesTheSuggestion() {
        XCTAssertEqual(
            ReviewPreferences.initialBase(
                remembered: develop, candidates: [candidate(main)], suggested: main),
            main)
        XCTAssertEqual(
            ReviewPreferences.initialBase(
                remembered: develop,
                candidates: [candidate(main), candidate(develop, disabled: "No commits to review")],
                suggested: main),
            main)
    }

    func testNoRememberedAndNoSuggestedBaseGivesNone() {
        XCTAssertNil(
            ReviewPreferences.initialBase(remembered: nil, candidates: [candidate(main)], suggested: nil))
    }

    func testADisabledSuggestionIsNotUsed() {
        XCTAssertNil(
            ReviewPreferences.initialBase(
                remembered: nil, candidates: [candidate(main, disabled: "No commits to review")],
                suggested: main))
    }
}
