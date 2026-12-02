import Foundation

/// Events parsed from terminal OSC escape sequences.
enum TerminalOSCEvent: Equatable {
    /// OSC 9, OSC 99, or OSC 777 notification (triggers `◉` attention ring).
    case notification(title: String?, body: String)
    /// OSC 9;4 progress update (`0` clears, `1`/`3`/`4` shows `◌` progress, `2` signals error).
    case progress(state: Int, percent: Int?)
    /// OSC 7 current working directory change (`file://host/path`).
    case workingDirectory(String)
}

/// Streaming parser for OSC 7, 9, 9;4, 99, and 777 escape sequences split across arbitrary PTY
/// read chunks, plus fixpoint-sanitized bracketed-paste encoding.
struct TerminalOSCParser {
    private enum State {
        case normal
        case seenEsc
        case inOSC
        case inOSCSawEsc
    }

    private var state: State = .normal
    private var buffer: [UInt8] = []
    private var overflowed = false
    /// Caps buffered OSC payload bytes so an unterminated escape sequence cannot grow unbounded.
    private static let maxPayloadBytes = 16 * 1024

    /// Feeds raw PTY output bytes and returns any completed OSC events in order.
    mutating func feed(_ data: Data) -> [TerminalOSCEvent] {
        var events: [TerminalOSCEvent] = []
        for byte in data {
            switch state {
            case .normal:
                if byte == 0x1B { // ESC
                    state = .seenEsc
                }
            case .seenEsc:
                if byte == 0x5D { // ']' -> OSC start
                    buffer.removeAll(keepingCapacity: true)
                    overflowed = false
                    state = .inOSC
                } else if byte == 0x1B {
                    state = .seenEsc
                } else {
                    state = .normal
                }
            case .inOSC:
                if byte == 0x07 { // BEL terminates OSC
                    if !overflowed, let event = Self.parsePayload(buffer) {
                        events.append(event)
                    }
                    buffer.removeAll(keepingCapacity: true)
                    overflowed = false
                    state = .normal
                } else if byte == 0x1B { // Possible ST (ESC \)
                    state = .inOSCSawEsc
                } else if !overflowed {
                    if buffer.count < Self.maxPayloadBytes {
                        buffer.append(byte)
                    } else {
                        overflowed = true
                        buffer.removeAll(keepingCapacity: false)
                    }
                }
            case .inOSCSawEsc:
                if byte == 0x5C { // '\' -> ST terminates OSC
                    if !overflowed, let event = Self.parsePayload(buffer) {
                        events.append(event)
                    }
                    buffer.removeAll(keepingCapacity: true)
                    overflowed = false
                    state = .normal
                } else if byte == 0x5D { // Back-to-back OSC
                    buffer.removeAll(keepingCapacity: true)
                    overflowed = false
                    state = .inOSC
                } else {
                    buffer.removeAll(keepingCapacity: true)
                    overflowed = false
                    state = .normal
                }
            }
        }
        return events
    }

    /// Wraps `text` in XTerm bracketed-paste delimiters (`ESC[200~` ... `ESC[201~`), stripping
    /// embedded paste delimiters in a fixpoint loop so nested sequences cannot reconstruct
    /// `ESC[201~` and break out of bracketed-paste mode.
    static func encodeBracketedPaste(_ text: String, pressEnter: Bool = false) -> Data {
        var sanitized = text
        let forbidden = ["\u{1B}[201~", "\u{1B}[200~", "\u{9B}201~", "\u{9B}200~"]
        while true {
            let before = sanitized
            for token in forbidden {
                sanitized = sanitized.replacingOccurrences(of: token, with: "")
            }
            if sanitized == before { break }
        }
        var payload = "\u{1B}[200~\(sanitized)\u{1B}[201~"
        if pressEnter {
            payload.append("\r")
        }
        return Data(payload.utf8)
    }

    private static func parsePayload(_ bytes: [UInt8]) -> TerminalOSCEvent? {
        guard let raw = String(bytes: bytes, encoding: .utf8) else { return nil }
        guard let firstSemi = raw.firstIndex(of: ";") else { return nil }
        let code = String(raw[..<firstSemi])
        let rest = String(raw[raw.index(after: firstSemi)...])

        switch code {
        case "7":
            if let path = parseOSC7Path(rest) {
                return .workingDirectory(path)
            }
            return nil

        case "9":
            // OSC 9;4;<state>;<progress?> is ConEmu / Ghostty progress reporting.
            if rest.hasPrefix("4;") {
                let parts = rest.dropFirst(2).split(separator: ";", omittingEmptySubsequences: false)
                guard let stateStr = parts.first, let progState = Int(stateStr) else { return nil }
                let percent = parts.count > 1 ? Int(parts[1]) : nil
                return .progress(state: progState, percent: percent)
            }
            let message = rest.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !message.isEmpty else { return nil }
            return .notification(title: nil, body: message)

        case "99":
            // Kitty notification protocol: `99;<metadata>;<payload>`
            guard let secondSemi = rest.firstIndex(of: ";") else {
                let body = rest.trimmingCharacters(in: .whitespacesAndNewlines)
                return body.isEmpty ? nil : .notification(title: nil, body: body)
            }
            let body = String(rest[rest.index(after: secondSemi)...])
                .trimmingCharacters(in: .whitespacesAndNewlines)
            guard !body.isEmpty else { return nil }
            return .notification(title: nil, body: body)

        case "777":
            // rxvt / Ghostty notification: `777;notify;<title>;<body>`
            let parts = rest.split(separator: ";", maxSplits: 2, omittingEmptySubsequences: false)
            guard parts.count >= 2, parts[0] == "notify" else { return nil }
            let title = String(parts[1]).trimmingCharacters(in: .whitespacesAndNewlines)
            let body = parts.count > 2
                ? String(parts[2]).trimmingCharacters(in: .whitespacesAndNewlines)
                : ""
            let finalBody = body.isEmpty ? title : body
            guard !finalBody.isEmpty else { return nil }
            return .notification(title: title.isEmpty ? nil : title, body: finalBody)

        default:
            return nil
        }
    }

    private static func parseOSC7Path(_ raw: String) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        guard let url = URL(string: trimmed), url.scheme?.lowercased() == "file" else { return nil }
        let path = url.path
        return path.isEmpty ? nil : path
    }
}
