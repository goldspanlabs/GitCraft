import XCTest
@testable import GitCraft

/// Where the app keeps its agent settings, which UI tests redirect with a launch argument.
final class AgentLaunchStoreTests: XCTestCase {
    private let suite = "gitcraft-agent-launch-\(UUID().uuidString)"
    private var defaults: UserDefaults!

    override func setUp() {
        defaults = UserDefaults(suiteName: suite)
    }

    override func tearDown() {
        defaults.removePersistentDomain(forName: suite)
    }

    func testANormalLaunchUsesTheUsualFileAndTheKeychain() {
        let stores = AgentModel.launchStores(defaults)

        XCTAssertEqual(stores.settings.url, AgentSettingsStore.defaultURL())
        XCTAssertTrue(stores.secrets is AgentKeychain)
    }

    func testAUITestLaunchUsesItsOwnFileAndNeverTheKeychain() {
        defaults.set("/tmp/gitcraft-ui/agents.json", forKey: "UITestAgentSettings")

        let stores = AgentModel.launchStores(defaults)

        XCTAssertEqual(stores.settings.url.path, "/tmp/gitcraft-ui/agents.json")
        XCTAssertTrue(stores.secrets is InMemoryAgentSecretStore)
    }
}
