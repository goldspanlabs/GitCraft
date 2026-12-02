import Foundation
import XCTest
@testable import GitCraft

final class PreferencesTests: XCTestCase {
    private var suiteName: String!
    private var defaults: UserDefaults!

    override func setUpWithError() throws {
        try super.setUpWithError()
        suiteName = "gitcraft-prefs-\(UUID().uuidString)"
        defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
    }

    override func tearDown() {
        defaults?.removePersistentDomain(forName: suiteName)
        defaults = nil
        suiteName = nil
        super.tearDown()
    }

    func testCommitsSortTopologicallyUntilAnOrderIsChosen() {
        defaults.removeObject(forKey: CommitSortPreference.storageKey)
        XCTAssertEqual(CommitSortPreference.current(in: defaults), .topological)
    }

    func testASavedSortOrderIsKept() {
        defaults.set("date", forKey: CommitSortPreference.storageKey)
        XCTAssertEqual(CommitSortPreference.current(in: defaults), .date)
    }
}
