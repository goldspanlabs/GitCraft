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

    func testBothAgentsAreShownAsReady() throws {
        try launch(aiEnabled: false)
        openAgentsPane()

        XCTAssertTrue(row("agent-row-claude").waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(row("agent-row-codex").exists)
        XCTAssertTrue(waitUntil(timeout: 30) { self.texts("Ready").count == 2 }, app.debugDescription)
        XCTAssertEqual(app.buttons.matching(identifier: "agent-recheck").count, 2)
        XCTAssertEqual(app.buttons.matching(identifier: "agent-test").count, 2)
    }

    func testRecheckNoticesThatAnAgentSignedOut() throws {
        try launch(aiEnabled: false)
        openAgentsPane()
        XCTAssertTrue(waitUntil(timeout: 30) { self.texts("Ready").count == 2 }, app.debugDescription)

        try agent.signOut()
        // The first row is Claude Code, the only one this signs out.
        app.buttons.matching(identifier: "agent-recheck").element(boundBy: 0).click()
        XCTAssertTrue(waitUntil(timeout: 30) { self.texts("Signed out").count == 1 }, app.debugDescription)

        try agent.signIn()
        app.buttons.matching(identifier: "agent-recheck").element(boundBy: 0).click()
        XCTAssertTrue(waitUntil(timeout: 30) { self.texts("Ready").count == 2 }, app.debugDescription)
    }

    func testTestAgentShowsWhatEachAgentWrote() throws {
        try launch(aiEnabled: false)
        openAgentsPane()
        let result = "Worked. It wrote: \(AgentStandIn.summary)"

        // Claude Code's row, then Codex's. Each shows its own result.
        for row in 0..<2 {
            let test = app.buttons.matching(identifier: "agent-test").element(boundBy: row)
            XCTAssertTrue(wait(for: test, toSatisfy: "isEnabled == true", timeout: 30))
            test.click()
            XCTAssertTrue(waitUntil(timeout: 30) { self.texts(result).count == row + 1 }, app.debugDescription)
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

    /// An agent's heading in the pane. Settings is not the first window, so the whole app is searched.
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
