import AppKit
import Foundation

/// Resolves files, images, URLs, and text dropped onto a terminal pane into shell-safe input.
@MainActor
enum TerminalDropHandler {
    private static let tempDirectoryName = "gitcraft-terminal-drops"
    private static let tempCleanupMaxAge: TimeInterval = 60 * 60 * 24

    nonisolated static var defaultTempDirectory: URL {
        FileManager.default.temporaryDirectory
            .appendingPathComponent(tempDirectoryName, isDirectory: true)
    }

    private static let legacyFilenamesPasteboardType = NSPasteboard.PasteboardType("NSFilenamesPboardType")

    static let supportedPasteboardTypes: [NSPasteboard.PasteboardType] = {
        var types: [NSPasteboard.PasteboardType] = [
            .fileURL,
            legacyFilenamesPasteboardType,
            .URL,
            .string,
        ]
        var seen = Set(types)
        for imageType in NSImage.imageTypes {
            let pbType = NSPasteboard.PasteboardType(imageType)
            if seen.insert(pbType).inserted {
                types.append(pbType)
            }
        }
        return types
    }()

    /// Returns `true` when `pasteboard` carries a file, image, URL, or text that can be
    /// inserted into the terminal (excluding internal GitCraft graph/sidebar drags).
    static func canAcceptDrag(from pasteboard: NSPasteboard) -> Bool {
        if hasFileURLs(on: pasteboard) { return true }

        if pasteboard.types?.contains(GitDragPayload.pasteboardType) == true {
            return false
        }

        if hasImageData(on: pasteboard) { return true }
        if pasteboard.canReadObject(forClasses: [NSURL.self], options: nil) { return true }
        if let text = pasteboard.string(forType: .string), !text.isEmpty { return true }
        return false
    }

    /// Extracts dropped items from `pasteboard` as terminal-ready text.
    ///
    /// Priority order:
    /// 1. File URLs -> POSIX paths, shell-escaped and space-separated (with trailing space).
    /// 2. Raw image data (without a file URL) -> saved as a temporary PNG/JPEG and its path returned.
    /// 3. Non-file URLs -> `absoluteString`.
    /// 4. Plain text -> raw string (paste safety is enforced by the terminal surface).
    static func extractDropText(
        from pasteboard: NSPasteboard,
        tempDirectory: URL = defaultTempDirectory
    ) -> String? {
        let filePaths = readFilePaths(from: pasteboard)
        if !filePaths.isEmpty {
            return filePaths.map { shellEscapePath($0) }.joined(separator: " ") + " "
        }

        if pasteboard.types?.contains(GitDragPayload.pasteboardType) == true {
            return nil
        }

        if let imageURL = materializeDroppedImage(from: pasteboard, in: tempDirectory) {
            return shellEscapePath(imageURL.path) + " "
        }

        if let urls = pasteboard.readObjects(forClasses: [NSURL.self], options: nil) as? [URL],
           let first = urls.first,
           !first.absoluteString.isEmpty {
            return first.absoluteString
        }

        if let text = pasteboard.string(forType: .string), !text.isEmpty {
            return text
        }

        return nil
    }

    /// Escapes a POSIX file path so shells and CLI agents parse spaces and metacharacters safely.
    nonisolated static func shellEscapePath(_ path: String) -> String {
        guard !path.isEmpty else { return "" }

        let hasControlChars = path.unicodeScalars.contains { scalar in
            let v = scalar.value
            return v < 0x20 || v == 0x7F || (v >= 0x80 && v <= 0x9F)
        }

        if hasControlChars {
            var out = "$'"
            for scalar in path.unicodeScalars {
                switch scalar.value {
                case 0x07: out += "\\a"
                case 0x08: out += "\\b"
                case 0x09: out += "\\t"
                case 0x0A: out += "\\n"
                case 0x0B: out += "\\v"
                case 0x0C: out += "\\f"
                case 0x0D: out += "\\r"
                case 0x1B: out += "\\e"
                case 0x27: out += "\\'"
                case 0x5C: out += "\\\\"
                case 0x00 ..< 0x20, 0x7F, 0x80 ... 0x9F:
                    for byte in String(scalar).utf8 {
                        out += String(format: "\\x%02x", byte)
                    }
                default:
                    out.unicodeScalars.append(scalar)
                }
            }
            out += "'"
            return out
        }

        var out = ""
        out.reserveCapacity(path.count + 8)
        for scalar in path.unicodeScalars {
            if scalar.value >= 0x80 || isUnescapedSafeASCII(scalar.value) {
                out.unicodeScalars.append(scalar)
            } else {
                out.append("\\")
                out.unicodeScalars.append(scalar)
            }
        }
        return out
    }

    private nonisolated static func isUnescapedSafeASCII(_ v: UInt32) -> Bool {
        switch v {
        case 0x30 ... 0x39, // 0-9
             0x41 ... 0x5A, // A-Z
             0x61 ... 0x7A, // a-z
             0x2B, // +
             0x2C, // ,
             0x2D, // -
             0x2E, // .
             0x2F, // /
             0x3A, // :
             0x40, // @
             0x5F, // _
             0x25: // %
            return true
        default:
            return false
        }
    }

    private static let supportedImageTypes: Set<NSPasteboard.PasteboardType> = {
        var types = Set(NSImage.imageTypes.map { NSPasteboard.PasteboardType($0) })
        types.insert(.png)
        types.insert(.tiff)
        types.insert(NSPasteboard.PasteboardType("public.jpeg"))
        return types
    }()

    private static func hasFileURLs(on pasteboard: NSPasteboard) -> Bool {
        if pasteboard.canReadObject(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) {
            return true
        }
        return !legacyFilePaths(from: pasteboard).isEmpty
    }

    private static func readFilePaths(from pasteboard: NSPasteboard) -> [String] {
        if let urls = pasteboard.readObjects(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) as? [URL], !urls.isEmpty {
            return urls.map { ($0 as NSURL).filePathURL?.path ?? $0.path }
        }
        return legacyFilePaths(from: pasteboard)
    }

    private static func legacyFilePaths(from pasteboard: NSPasteboard) -> [String] {
        guard let data = pasteboard.data(forType: legacyFilenamesPasteboardType),
              let plist = try? PropertyListSerialization.propertyList(from: data, options: [], format: nil),
              let paths = plist as? [String]
        else {
            return []
        }
        return paths.filter { !$0.isEmpty }
    }

    private static func hasImageData(on pasteboard: NSPasteboard) -> Bool {
        let types = Set(pasteboard.types ?? [])
        return !types.isDisjoint(with: supportedImageTypes)
    }

    private static func materializeDroppedImage(
        from pasteboard: NSPasteboard,
        in directory: URL
    ) -> URL? {
        let payload: (data: Data, ext: String)?
        if let pngData = pasteboard.data(forType: .png), !pngData.isEmpty {
            payload = (pngData, "png")
        } else if let jpegData = pasteboard.data(forType: NSPasteboard.PasteboardType("public.jpeg")),
                  !jpegData.isEmpty {
            payload = (jpegData, "jpg")
        } else if let image = (pasteboard.readObjects(forClasses: [NSImage.self], options: nil) as? [NSImage])?.first,
                  let tiff = image.tiffRepresentation,
                  let rep = NSBitmapImageRep(data: tiff),
                  let pngData = rep.representation(using: .png, properties: [:]) {
            payload = (pngData, "png")
        } else {
            payload = nil
        }

        guard let payload else { return nil }

        let fm = FileManager.default
        do {
            try fm.createDirectory(at: directory, withIntermediateDirectories: true)
            cleanupExpiredDrops(in: directory, fileManager: fm)
            let filename = "drop-\(UUID().uuidString.prefix(8).lowercased()).\(payload.ext)"
            let targetURL = directory.appendingPathComponent(filename, isDirectory: false)
            try payload.data.write(to: targetURL, options: .atomic)
            return targetURL
        } catch {
            return nil
        }
    }

    private static func cleanupExpiredDrops(in directory: URL, fileManager: FileManager) {
        let cutoff = Date().addingTimeInterval(-tempCleanupMaxAge)
        guard let urls = try? fileManager.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: [.contentModificationDateKey],
            options: .skipsHiddenFiles
        ) else { return }

        for url in urls {
            guard let values = try? url.resourceValues(forKeys: [.contentModificationDateKey]),
                  let modified = values.contentModificationDate,
                  modified < cutoff else { continue }
            try? fileManager.removeItem(at: url)
        }
    }
}

/// Non-hit-testing overlay shown over a terminal surface while a valid drag hovers.
@MainActor
final class TerminalDropHighlightOverlay: NSView {
    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        autoresizingMask = [.width, .height]
        layer?.borderWidth = 2
        layer?.cornerRadius = 4
        updateColors()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        updateColors()
    }

    override func hitTest(_: NSPoint) -> NSView? {
        nil
    }

    private func updateColors() {
        let accent = NSColor.controlAccentColor
        layer?.borderColor = accent.withAlphaComponent(0.75).cgColor
        layer?.backgroundColor = accent.withAlphaComponent(0.06).cgColor
    }
}
