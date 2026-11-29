import XCTest

/// End-to-end checks for Discard All Changes… on the history's working changes row.
final class DiscardAllUITests: XCTestCase {
    private var fixture: FixtureRepository!
    private var app: XCUIApplication!

    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    override func tearDownWithError() throws {
        app?.terminate()
        if let fixture { try? FileManager.default.removeItem(at: fixture.root) }
    }

    func testDiscardAllCancelKeepsEverythingAndConfirmRemovesIt() throws {
        // README.md has a staged edit, main.txt an unstaged one, and notes.txt is untracked.
        try launch(FixtureRepository.make(
            stagedChange: true, twoBranches: true, unstagedFiles: ["main.txt"], untrackedFile: true
        ))
        try "ignored.log\n".write(to: file(".git/info/exclude"), atomically: true, encoding: .utf8)
        try "keep\n".write(to: file("ignored.log"), atomically: true, encoding: .utf8)

        openDiscardAllItem().click()
        let cancel = app.sheets.buttons["Cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 10), "discarding asks first")
        cancel.click()

        XCTAssertTrue(wait(for: app.sheets.firstMatch, toSatisfy: "exists == false", timeout: 10))
        XCTAssertEqual(try fixture.stagedFiles(), ["README.md"])
        XCTAssertTrue(try fixture.isModified("main.txt"))
        XCTAssertTrue(exists(FixtureRepository.untrackedFileName))

        openDiscardAllItem().click()
        let confirm = app.sheets.buttons["Discard All"]
        XCTAssertTrue(confirm.waitForExistence(timeout: 10))
        confirm.click()

        XCTAssertTrue(
            waitUntil(timeout: 30) { (try? self.fixture.git(["status", "--porcelain"])) == "" },
            "the working tree is clean"
        )
        XCTAssertFalse(exists(FixtureRepository.untrackedFileName))
        XCTAssertTrue(exists("ignored.log"))
        XCTAssertTrue(row("Working Changes (Clean)").waitForExistence(timeout: 20))
    }

    func testDiscardAllIsDisabledDuringAMerge() throws {
        try launch(FixtureRepository.make(conflict: .merge))
        // Wait for the status to load, so the item isn't disabled just for having no changes.
        XCTAssertTrue(row("Working Changes (1 modified)").waitForExistence(timeout: 60))

        let discard = openDiscardAllItem()
        XCTAssertFalse(discard.isEnabled)
        app.typeKey(.escape, modifierFlags: [])

        XCTAssertTrue(fixture.gitDirContains("MERGE_HEAD"))
    }

    // MARK: Helpers

    private func launch(_ fixture: FixtureRepository) throws {
        self.fixture = fixture
        app = XCUIApplication(url: try GitCraftApp.bundleURL())
        app.launchArguments = ["-UITestOpenRepository", fixture.mainPath]
        app.launchEnvironment = GitCraftApp.isolatedGitEnvironment
        app.launch()
    }

    /// Right-clicks the working changes row and returns the menu item.
    private func openDiscardAllItem() -> XCUIElement {
        let workingChanges = row("Working Changes (")
        XCTAssertTrue(workingChanges.waitForExistence(timeout: 60))
        rightClick(workingChanges)
        let item = app.menuItems["Discard All Changes…"]
        XCTAssertTrue(item.waitForExistence(timeout: 10))
        return item
    }

    private func row(_ prefix: String) -> XCUIElement {
        app.tables.staticTexts
            .matching(NSPredicate(format: "value BEGINSWITH %@ OR label BEGINSWITH %@", prefix, prefix))
            .firstMatch
    }

    private func file(_ path: String) -> URL {
        URL(fileURLWithPath: fixture.mainPath).appendingPathComponent(path)
    }

    private func exists(_ path: String) -> Bool {
        FileManager.default.fileExists(atPath: file(path).path)
    }
}
