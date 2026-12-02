// swift-tools-version: 5.9
import Foundation
import PackageDescription

let ghosttyFrameworkPath = "Frameworks/GhosttyKit.xcframework"
let hasGhosttyKit = FileManager.default.fileExists(
    atPath: URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()
        .appendingPathComponent(ghosttyFrameworkPath)
        .path
)

var appDependencies: [Target.Dependency] = []
var extraTargets: [Target] = []
var extraLinkerSettings: [LinkerSetting] = []
if hasGhosttyKit {
    appDependencies.append("GhosttyKit")
    extraTargets.append(.binaryTarget(name: "GhosttyKit", path: ghosttyFrameworkPath))
    extraLinkerSettings.append(contentsOf: [
        .linkedFramework("Carbon"),
        .linkedFramework("CoreText"),
        .linkedFramework("IOSurface"),
        .linkedFramework("Metal"),
        .linkedFramework("QuartzCore"),
        .linkedLibrary("c++"),
    ])
}

let package = Package(
    name: "GitCraft",
    platforms: [.macOS("15.0")],
    products: [.executable(name: "GitCraft", targets: ["GitCraft"])],
    targets: [
        .executableTarget(
            name: "GitCraft",
            dependencies: appDependencies,
            path: "Sources",
            linkerSettings: [
                .linkedFramework("AppKit"),
                .linkedFramework("Security"),
                .linkedFramework("SwiftUI"),
                .linkedFramework("WebKit"),
                .linkedLibrary("gitcraft_core", .when(platforms: [.macOS])),
            ] + extraLinkerSettings
        ),
        .testTarget(
            name: "GitCraftTests",
            dependencies: ["GitCraft"],
            path: "Tests/GitCraftTests"
        ),
    ] + extraTargets
)
