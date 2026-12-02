import Foundation
import XCTest

/// Runs `git` in `directory` and returns what it printed. A non-zero exit fails the calling test.
@discardableResult
func git(
    _ arguments: [String],
    in directory: URL,
    file: StaticString = #filePath,
    line: UInt = #line
) throws -> String {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
    process.arguments = arguments
    process.currentDirectoryURL = directory
    let pipe = Pipe()
    process.standardOutput = pipe
    process.standardError = pipe
    try process.run()
    let output = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
    process.waitUntilExit()
    XCTAssertEqual(
        process.terminationStatus, 0,
        "git \(arguments.joined(separator: " ")) failed: \(output)",
        file: file, line: line
    )
    return output
}

/// A new, not yet created folder in the temporary directory, named `<prefix>-<UUID>`.
func temporaryFolderURL(_ prefix: String) -> URL {
    FileManager.default.temporaryDirectory
        .appendingPathComponent("\(prefix)-\(UUID().uuidString)", isDirectory: true)
}

/// Builds a template Git repository once per process and clones it on demand via
/// `FileManager.copyItem` (copy-on-write on APFS), avoiding repeated `git init`/`commit` forks.
final class CachedRepoTemplate: @unchecked Sendable {
    private let lock = NSLock()
    private let prefix: String
    private let build: (URL) throws -> Void
    private var templateURL: URL?

    init(_ prefix: String, build: @escaping (URL) throws -> Void) {
        self.prefix = prefix
        self.build = build
    }

    @discardableResult
    func clone(to destination: URL) throws -> URL {
        let source: URL = try lock.withLock {
            if let existing = templateURL, FileManager.default.fileExists(atPath: existing.path) {
                return existing
            }
            let staging = temporaryFolderURL("\(prefix)-template")
            try build(staging)
            templateURL = staging
            return staging
        }
        let fm = FileManager.default
        try fm.createDirectory(at: destination.deletingLastPathComponent(), withIntermediateDirectories: true)
        if fm.fileExists(atPath: destination.path) {
            try fm.removeItem(at: destination)
        }
        try fm.copyItem(at: source, to: destination)
        return destination
    }
}

private func buildEmptyTestRepository(at url: URL) throws {
    try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
    try git(["init", "-b", "main"], in: url)
    try git(["config", "user.name", "GitCraft Tests"], in: url)
    try git(["config", "user.email", "tests@gitcraft.local"], in: url)
}

private let emptyRepoTemplate = CachedRepoTemplate("gitcraft-empty-repo") { url in
    try buildEmptyTestRepository(at: url)
}

private let committedRepoTemplate = CachedRepoTemplate("gitcraft-committed-repo") { url in
    try buildEmptyTestRepository(at: url)
    try "hello\n".write(to: url.appendingPathComponent("README.md"), atomically: true, encoding: .utf8)
    try git(["add", "README.md"], in: url)
    try git(["commit", "-m", "initial"], in: url)
}

private let uncommittedRepoTemplate = CachedRepoTemplate("gitcraft-uncommitted-repo") { url in
    try buildEmptyTestRepository(at: url)
    try "hello\n".write(to: url.appendingPathComponent("README.md"), atomically: true, encoding: .utf8)
}

/// Creates an empty repository at `url` on `main`, with a commit identity set.
@discardableResult
func initTestRepository(at url: URL) throws -> URL {
    try emptyRepoTemplate.clone(to: url)
}

/// Creates a repository at `url` holding a `README.md`. With `commit` it is committed as
/// "initial"; without, it is left untracked.
@discardableResult
func makeTestRepository(at url: URL, commit: Bool = true) throws -> URL {
    try (commit ? committedRepoTemplate : uncommittedRepoTemplate).clone(to: url)
}
