import XCTest

/// End-to-end checks for Settings ▸ Agents, with a script standing in for both agents.
final class AgentSettingsUITests: XCTestCase {
    private var fixture: FixtureRepository!
    private var agent: AgentStandIn!
    private var app: XCUIApplication!

    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    override func tearDownWithError() throws {
        app?.terminate()
        if let fixture { try? FileManager.default.removeItem(at: fixture.root) }
    }

    func testNoAgentIsShownWhileAIFeaturesAreOff() throws {
        try launch(aiEnabled: false)
        openAgentsPane()

        XCTAssertTrue(row("agents-enable").waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertFalse(row("agent-row-claude").exists)
        XCTAssertFalse(row("agent-row-codex").exists)
    }

    func testBothAgentsAreShownAsReadyInCollapsedRows() throws {
        try launch(aiEnabled: true)
        openAgentsPane()

        XCTAssertTrue(row("agent-row-claude").waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(row("agent-row-codex").exists)
        XCTAssertTrue(waitUntil(timeout: 30) { self.texts("Ready").count == 2 }, app.debugDescription)
        XCTAssertEqual(app.buttons.matching(identifier: "agent-recheck").count, 0, "rows start collapsed")

        toggleRow("agent-row-claude")

        XCTAssertTrue(app.buttons["agent-recheck"].firstMatch.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(app.buttons.matching(identifier: "agent-test").count, 1)
    }

    func testRecheckNoticesThatAnAgentSignedOut() throws {
        try launch(aiEnabled: true)
        openAgentsPane()
        XCTAssertTrue(waitUntil(timeout: 30) { self.texts("Ready").count == 2 }, app.debugDescription)
        // Claude Code's row, the only agent this signs out.
        toggleRow("agent-row-claude")
        let recheck = app.buttons["agent-recheck"].firstMatch
        XCTAssertTrue(recheck.waitForExistence(timeout: 10), app.debugDescription)

        try agent.signOut()
        recheck.click()
        XCTAssertTrue(waitUntil(timeout: 30) { self.texts("Signed out").count == 1 }, app.debugDescription)

        try agent.signIn()
        recheck.click()
        XCTAssertTrue(waitUntil(timeout: 30) { self.texts("Ready").count == 2 }, app.debugDescription)
    }

    func testTestAgentShowsWhatEachAgentWrote() throws {
        try launch(aiEnabled: true)
        openAgentsPane()
        let result = "Worked. It wrote: \(AgentStandIn.summary)"

        // One row open at a time, so its buttons and result stay inside the window.
        for identifier in ["agent-row-claude", "agent-row-codex"] {
            toggleRow(identifier)
            let test = app.buttons["agent-test"].firstMatch
            XCTAssertTrue(wait(for: test, toSatisfy: "isEnabled == true", timeout: 30))
            XCTAssertEqual(texts(result).count, 0, "another agent's result is not shown here")
            test.click()
            XCTAssertTrue(waitUntil(timeout: 30) { self.texts(result).count == 1 }, app.debugDescription)
            toggleRow(identifier)
            XCTAssertTrue(test.waitForNonExistence(timeout: 10), app.debugDescription)
        }
    }

    func testTurningOnAIFeaturesAsksFirstAndEnablesGenerate() throws {
        try launch(aiEnabled: false, privacyNoticeSeen: false)
        let generate = app.buttons["generate-commit-message"]
        XCTAssertTrue(generate.waitForExistence(timeout: 60))
        XCTAssertFalse(generate.isEnabled)
        openAgentsPane()
        let toggle = app.descendants(matching: .any).matching(identifier: "agents-enable").firstMatch
        XCTAssertTrue(toggle.waitForExistence(timeout: 10))
        let notice = app.staticTexts["Before you turn this on"].firstMatch

        toggle.click()
        XCTAssertTrue(notice.waitForExistence(timeout: 10))
        // Looked for in the alert: the Touch Bar repeats its buttons, and can't be clicked.
        app.sheets.buttons["Cancel"].firstMatch.click()
        XCTAssertTrue(notice.waitForNonExistence(timeout: 10))
        XCTAssertFalse(generate.isEnabled, "declining leaves AI features off")

        toggle.click()
        XCTAssertTrue(notice.waitForExistence(timeout: 10))
        app.sheets.buttons["Turn On"].firstMatch.click()

        XCTAssertTrue(wait(for: generate, toSatisfy: "isEnabled == true", timeout: 30))
    }

    // MARK: Helpers

    /// Static texts reading exactly `value`. SwiftUI puts a text's words in its value.
    private func texts(_ value: String) -> XCUIElementQuery {
        app.staticTexts.matching(NSPredicate(format: "value == %@ OR label == %@", value, value))
    }

    /// Opens or closes an agent's row by clicking its name.
    private func toggleRow(_ identifier: String) {
        let name = row(identifier)
        XCTAssertTrue(name.waitForExistence(timeout: 10), app.debugDescription)
        name.click()
    }

    /// An element of the pane, such as an agent's name. Settings is not the first window, so
    /// the whole app is searched.
    private func row(_ identifier: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: identifier).firstMatch
    }

    private func openAgentsPane() {
        XCTAssertTrue(app.textFields["commit-summary"].waitForExistence(timeout: 60))
        app.typeKey(",", modifierFlags: .command)
        let tab = app.toolbars.buttons["Agents"].firstMatch
        XCTAssertTrue(tab.waitForExistence(timeout: 10), app.debugDescription)
        tab.click()
    }

    private func launch(aiEnabled: Bool, privacyNoticeSeen: Bool = true) throws {
        fixture = try FixtureRepository.make(stagedChange: true)
        agent = try AgentStandIn(
            folder: fixture.root.appendingPathComponent("agent"),
            aiEnabled: aiEnabled, privacyNoticeSeen: privacyNoticeSeen)
        app = XCUIApplication(url: try GitCraftApp.bundleURL())
        app.launchArguments = ["-UITestOpenRepository", fixture.mainPath] + agent.launchArguments
        app.launchEnvironment = GitCraftApp.isolatedGitEnvironment
        app.launch()
    }
}
