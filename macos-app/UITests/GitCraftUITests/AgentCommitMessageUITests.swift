import XCTest

/// End-to-end checks for the Generate button in the commit composer, with a script standing in
/// for the agent.
final class AgentCommitMessageUITests: XCTestCase {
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

    func testGenerateIsDisabledWhenAIFeaturesAreOff() throws {
        try launch(stagedChange: true, aiEnabled: false)

        XCTAssertTrue(generate.waitForExistence(timeout: 60))
        // A staged file is listed, so the button isn't disabled for want of changes.
        XCTAssertTrue(app.element("staged-file:README.md").waitForExistence(timeout: 20))
        XCTAssertFalse(generate.isEnabled)
        XCTAssertFalse(app.element("commit-message-preset").isEnabled)
    }

    func testGenerateIsDisabledWithNothingStaged() throws {
        try launch(stagedChange: false, aiEnabled: true)

        XCTAssertTrue(generate.waitForExistence(timeout: 60))
        XCTAssertFalse(
            waitUntil(timeout: 3) { generate.isEnabled },
            "there is nothing to write a message from"
        )
    }

    func testGenerateIsDisabledWhenTheAgentIsSignedOut() throws {
        try launch(stagedChange: true, aiEnabled: true) { try $0.signOut() }

        XCTAssertTrue(app.element("staged-file:README.md").waitForExistence(timeout: 60))
        XCTAssertTrue(wait(for: generate, toSatisfy: "isEnabled == false", timeout: 20))
        XCTAssertFalse(agent.hasRun)
    }

    func testGenerateFillsTheComposerWithoutCommitting() throws {
        try launch(stagedChange: true, aiEnabled: true)
        let headBefore = try fixture.commitID("HEAD")

        clickGenerate()

        XCTAssertTrue(wait(for: summary, toSatisfy: "value == %@", argument: AgentStandIn.summary, timeout: 30))
        XCTAssertTrue(wait(for: details, toSatisfy: "value == %@", argument: AgentStandIn.description, timeout: 10))
        XCTAssertTrue(agent.input.contains("+hello, staged"), "the staged change was sent")
        XCTAssertEqual(try fixture.commitID("HEAD"), headBefore, "nothing is committed")
    }

    func testGenerateAsksBeforeReplacingTextAndTheTextCanBeRestored() throws {
        try launch(stagedChange: true, aiEnabled: true)
        XCTAssertTrue(summary.waitForExistence(timeout: 60))
        summary.click()
        summary.typeText("My own words")

        // Declining leaves the text and starts nothing.
        clickGenerate()
        let question = app.staticTexts["Replace the message you have typed?"].firstMatch
        XCTAssertTrue(question.waitForExistence(timeout: 10))
        app.typeKey(.escape, modifierFlags: [])
        XCTAssertTrue(question.waitForNonExistence(timeout: 10))
        XCTAssertEqual(summary.value as? String, "My own words")
        XCTAssertFalse(agent.hasRun)

        clickGenerate()
        // Looked for in the dialog: the Touch Bar repeats its buttons, and can't be clicked.
        let replace = app.sheets.buttons["Replace"].firstMatch
        XCTAssertTrue(replace.waitForExistence(timeout: 10))
        replace.click()
        XCTAssertTrue(wait(for: summary, toSatisfy: "value == %@", argument: AgentStandIn.summary, timeout: 30))

        let restore = app.windows.buttons["Restore"].firstMatch
        XCTAssertTrue(restore.waitForExistence(timeout: 10))
        restore.click()
        XCTAssertTrue(wait(for: summary, toSatisfy: "value == %@", argument: "My own words", timeout: 10))
    }

    func testCancelStopsTheAgentAndLeavesTheComposerAlone() throws {
        try launch(stagedChange: true, aiEnabled: true) { try $0.holdAnswer() }

        clickGenerate()
        XCTAssertTrue(waitUntil(timeout: 30) { agent.runProcessID != nil }, "the agent started")
        let process = try XCTUnwrap(agent.runProcessID)
        // A link-style button isn't reported as a button, so it is found by id.
        let cancel = app.element("cancel-commit-message")
        XCTAssertTrue(cancel.waitForExistence(timeout: 10))
        cancel.click()

        XCTAssertTrue(generate.waitForExistence(timeout: 10), "the button comes back")
        XCTAssertTrue(waitUntil(timeout: 15) { kill(process, 0) != 0 }, "no agent is left running")
        XCTAssertEqual(summary.value as? String ?? "", "")
    }

    // MARK: Helpers

    private var generate: XCUIElement { app.buttons["generate-commit-message"] }
    private var summary: XCUIElement { app.textFields["commit-summary"] }
    private var details: XCUIElement { app.textViews["commit-description"] }

    private func clickGenerate() {
        XCTAssertTrue(generate.waitForExistence(timeout: 60))
        XCTAssertTrue(wait(for: generate, toSatisfy: "isEnabled == true", timeout: 30))
        generate.click()
    }

    private func launch(
        stagedChange: Bool, aiEnabled: Bool,
        prepare: (AgentStandIn) throws -> Void = { _ in }
    ) throws {
        fixture = try FixtureRepository.make(stagedChange: stagedChange)
        agent = try AgentStandIn(folder: fixture.root.appendingPathComponent("agent"), aiEnabled: aiEnabled)
        try prepare(agent)
        app = XCUIApplication(url: try GitCraftApp.bundleURL())
        app.launchArguments = ["-UITestOpenRepository", fixture.mainPath] + agent.launchArguments
        app.launchEnvironment = GitCraftApp.isolatedGitEnvironment
        app.launch()
    }
}
