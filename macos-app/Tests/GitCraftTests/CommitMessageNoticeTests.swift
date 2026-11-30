import XCTest
@testable import GitCraft

final class CommitMessageNoticeTests: XCTestCase {
    @MainActor
    func testNothingLeftOutGivesNoNotice() {
        XCTAssertNil(RepoTab.omissionNotice(excluded: [], truncated: false))
    }

    @MainActor
    func testLeftOutFilesAndTruncationAreNamed() throws {
        let notice = try XCTUnwrap(
            RepoTab.omissionNotice(
                excluded: [".env (looks like a secret)", "a.png (binary file)", "b.lock (lockfile)", "c", "d"],
                truncated: true))
        XCTAssertTrue(notice.contains(".env (looks like a secret)"))
        // Every file is named, so nothing is left out of the list of what was left out.
        XCTAssertTrue(notice.contains("c; d."), notice)
        XCTAssertTrue(notice.contains("size limit"))
    }
}
