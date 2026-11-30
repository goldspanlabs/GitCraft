import XCTest
@testable import GitCraft

final class PreferencesTests: XCTestCase {
    private var savedSort: Any?

    override func setUp() {
        super.setUp()
        savedSort = UserDefaults.standard.object(forKey: CommitSortPreference.storageKey)
    }

    override func tearDown() {
        UserDefaults.standard.set(savedSort, forKey: CommitSortPreference.storageKey)
        super.tearDown()
    }

    func testCommitsSortTopologicallyUntilAnOrderIsChosen() {
        UserDefaults.standard.removeObject(forKey: CommitSortPreference.storageKey)
        XCTAssertEqual(CommitSortPreference.current, .topological)
    }

    func testASavedSortOrderIsKept() {
        UserDefaults.standard.set("date", forKey: CommitSortPreference.storageKey)
        XCTAssertEqual(CommitSortPreference.current, .date)
    }
}
