import XCTest
@testable import GitCraft

/// What an agent's card in Settings ▸ Agents shows.
final class AgentCardTextTests: XCTestCase {
    private let presets = ["sonnet", "opus"]

    func testModelSelectionFollowsTheSavedName() {
        func selection(_ model: String?, choseCustom: Bool = false) -> AgentModelSelection {
            .of(tier: nil, model: model, families: presets, choseCustom: choseCustom)
        }
        XCTAssertEqual(selection(nil), .standard)
        XCTAssertEqual(selection(""), .standard)
        XCTAssertEqual(selection("opus"), .family("opus"))
        XCTAssertEqual(selection("gpt-x"), .custom)
        XCTAssertEqual(selection(nil, choseCustom: true), .custom)
        // Typing a name that spells a preset keeps the field being typed in.
        XCTAssertEqual(selection("opus", choseCustom: true), .custom)
    }

    func testASavedTierIsSelectedWhateverElseIsSaved() {
        XCTAssertEqual(
            AgentModelSelection.of(tier: .balance, model: "gpt-x", families: presets, choseCustom: true),
            .tier(.balance))
    }

    func testTierIsSavedByNameAndAnUnknownNameIsIgnored() throws {
        var choice = AgentChoice()
        choice.modelTier = .intelligence
        XCTAssertEqual(choice.tier, "intelligence")
        let saved = try JSONDecoder().decode(AgentChoice.self, from: Data(#"{"tier":"turbo","model":"opus"}"#.utf8))
        XCTAssertNil(saved.modelTier)
        XCTAssertEqual(saved.model, "opus")
    }

    func testTheCardSaysWhichModelCouldNotBeFound() {
        XCTAssertNil(AgentProgram.unavailableNote(family: nil, agent: "Codex"))
        XCTAssertEqual(
            AgentProgram.unavailableNote(family: "astra", agent: "Codex"),
            "Codex didn't list an astra model, so its default model is used.")
    }

    func testProgramRowIsHiddenWhileTheFoundProgramWorks() {
        XCTAssertFalse(AgentProgram.showsRow(probe: nil, customPath: nil))
        XCTAssertFalse(AgentProgram.showsRow(probe: probe(), customPath: nil))
    }

    func testProgramRowAppearsWhenItMatters() {
        XCTAssertTrue(AgentProgram.showsRow(probe: nil, customPath: "/opt/claude"))
        XCTAssertTrue(AgentProgram.showsRow(probe: probe(path: nil), customPath: nil))
        XCTAssertTrue(AgentProgram.showsRow(probe: probe(problem: "It did not run."), customPath: nil))
    }

    func testPathUnderHomeIsShortened() {
        XCTAssertEqual(AgentProgram.shortPath("/Users/a/.local/bin/claude", home: "/Users/a"), "~/.local/bin/claude")
        XCTAssertEqual(AgentProgram.shortPath("/Users/ab/claude", home: "/Users/a"), "/Users/ab/claude")
        XCTAssertEqual(AgentProgram.shortPath("/usr/bin/claude", home: "/Users/a"), "/usr/bin/claude")
    }

    func testVersionIsReducedToItsNumber() {
        XCTAssertEqual(AgentProgram.shortVersion("2.1.330 (Claude Code)"), "2.1.330")
        XCTAssertEqual(AgentProgram.shortVersion("codex-cli 0.171.0"), "0.171.0")
        XCTAssertEqual(AgentProgram.shortVersion("nightly"), "nightly")
    }

    func testHoverTextNamesTheProgramVersionAndHowItWasFound() {
        XCTAssertEqual(
            AgentProgram.detail(probe: probe()),
            "/usr/bin/claude\n2.1.0 (Claude Code)\nOn your PATH")
        XCTAssertNil(AgentProgram.detail(probe: probe(path: nil)))
        XCTAssertNil(AgentProgram.detail(probe: nil))
    }

    func testSignInDetailIsShownOnlyWhenSomethingIsWrong() {
        XCTAssertEqual(AgentProgram.messages(probe: probe(auth: .ready, authDetail: "claude.ai")), [])
        XCTAssertEqual(AgentProgram.messages(probe: probe(auth: .configuredByProfile, authDetail: "KEY")), [])
        XCTAssertEqual(AgentProgram.messages(probe: probe(auth: .signedOut, authDetail: "No login")), ["No login"])
        XCTAssertEqual(
            AgentProgram.messages(probe: probe(auth: .cannotTell, authDetail: "KEY", problem: "Timed out.")),
            ["Timed out.", "KEY"])
    }

    private func probe(
        path: String? = "/usr/bin/claude", auth: AgentAuthState? = .ready,
        authDetail: String? = nil, problem: String? = nil
    ) -> AgentProbe {
        AgentProbe(
            adapter: .claudeCode, binaryPath: path, foundVia: path == nil ? nil : .path,
            version: path == nil ? nil : "2.1.0 (Claude Code)", auth: auth,
            authDetail: authDetail, problem: problem, models: [])
    }
}
