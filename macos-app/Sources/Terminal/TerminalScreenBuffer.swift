import Foundation

/// Lightweight VT100/ANSI screen-buffer terminal emulator for the built-in PTY surface.
///
/// Handles cursor movement (`CUP`/`HVP`/`CUU`/`CUD`/`CUF`/`CUB`/`CHA`/`VPA`), erase operations
/// (`ED`/`EL`), scroll regions, alternate screen buffer (`?1049h`/`?1049l`), and DSR (`CSI 6n`)
/// cursor-position queries so full-screen TUI coding agents (`opencode`, `claude`, `vim`) render
/// cleanly when `GhosttyKit.xcframework` is not bundled.
struct TerminalScreenBuffer {
    private enum ParseState {
        case ground
        case esc
        case csi
        case osc
        case oscEsc
    }

    private(set) var cols: Int
    private(set) var rows: Int
    /// Tracks DEC private mode 2004 (`CSI ?2004h` / `CSI ?2004l`) negotiated by the child shell/TUI.
    private(set) var isBracketedPasteEnabled = false
    private var grid: [[Character]]
    private var cursorRow = 0
    private var cursorCol = 0

    // Saved primary screen when alternate screen (?1049h / ?47h) is active.
    private var isAlternateScreen = false
    private var savedGrid: [[Character]]?
    private var savedCursor: (Int, Int) = (0, 0)

    private var state: ParseState = .ground
    private var csiParams = ""

    init(cols: Int = 100, rows: Int = 28) {
        self.cols = max(10, cols)
        self.rows = max(4, rows)
        self.grid = Self.blankGrid(rows: self.rows, cols: self.cols)
    }

    mutating func resize(cols newCols: Int, rows newRows: Int) {
        let clampedCols = max(10, newCols)
        let clampedRows = max(4, newRows)
        guard clampedCols != cols || clampedRows != rows else { return }

        var next = Self.blankGrid(rows: clampedRows, cols: clampedCols)
        let copyRows = min(rows, clampedRows)
        let copyCols = min(cols, clampedCols)
        for r in 0..<copyRows {
            for c in 0..<copyCols {
                next[r][c] = grid[r][c]
            }
        }
        cols = clampedCols
        rows = clampedRows
        grid = next
        cursorRow = min(cursorRow, rows - 1)
        cursorCol = min(cursorCol, cols - 1)
    }

    mutating func clear() {
        grid = Self.blankGrid(rows: rows, cols: cols)
        cursorRow = 0
        cursorCol = 0
    }

    /// Feeds decoded UTF-8 text into the terminal emulator. Returns any reply payloads (such as
    /// DSR `CSI 6n` cursor position reports) that should be written back to the PTY.
    mutating func feed(_ text: String) -> [Data] {
        var replies: [Data] = []
        for ch in text {
            switch state {
            case .ground:
                handleGround(ch)
            case .esc:
                switch ch {
                case "[":
                    csiParams = ""
                    state = .csi
                case "]":
                    state = .osc
                case "7": // DECSC
                    savedCursor = (cursorRow, cursorCol)
                    state = .ground
                case "8": // DECRC
                    cursorRow = min(savedCursor.0, rows - 1)
                    cursorCol = min(savedCursor.1, cols - 1)
                    state = .ground
                case "c": // RIS full reset
                    grid = Self.blankGrid(rows: rows, cols: cols)
                    cursorRow = 0
                    cursorCol = 0
                    isBracketedPasteEnabled = false
                    state = .ground
                default:
                    state = .ground
                }
            case .csi:
                if let ascii = ch.asciiValue, ascii >= 0x40 && ascii <= 0x7E {
                    if let reply = handleCSI(final: ch, params: csiParams) {
                        replies.append(reply)
                    }
                    csiParams = ""
                    state = .ground
                } else {
                    if csiParams.count < 128 {
                        csiParams.append(ch)
                    }
                }
            case .osc:
                if ch == "\u{07}" {
                    state = .ground
                } else if ch == "\u{1B}" {
                    state = .oscEsc
                }
            case .oscEsc:
                if ch == "\\" {
                    state = .ground
                } else if ch == "]" {
                    state = .osc
                } else {
                    state = .ground
                }
            }
        }
        return replies
    }

    /// Renders the current visible terminal grid as newline-separated text.
    func render() -> String {
        var lines: [String] = []
        lines.reserveCapacity(rows)
        for row in grid {
            var end = row.count
            while end > 0 && row[end - 1] == " " {
                end -= 1
            }
            lines.append(String(row[0..<end]))
        }
        // Trim trailing blank rows below cursor for clean scrolling while keeping cursor row visible.
        var lastLine = max(cursorRow, 0)
        for r in stride(from: lines.count - 1, through: 0, by: -1) {
            if !lines[r].isEmpty {
                lastLine = max(lastLine, r)
                break
            }
        }
        return lines[0...min(lastLine, lines.count - 1)].joined(separator: "\n")
    }

    private mutating func handleGround(_ ch: Character) {
        switch ch {
        case "\u{1B}":
            state = .esc
        case "\r\n":
            // Swift groups CRLF into a single extended grapheme cluster `Character`.
            cursorCol = 0
            lineFeed()
        case "\r":
            cursorCol = 0
        case "\n":
            lineFeed()
        case "\u{08}": // BS
            cursorCol = max(0, cursorCol - 1)
        case "\t":
            let nextTab = ((cursorCol / 8) + 1) * 8
            cursorCol = min(cols - 1, nextTab)
        case "\u{07}": // BEL
            break
        default:
            if let scalar = ch.unicodeScalars.first, scalar.value < 0x20 {
                return
            }
            if cursorCol >= cols {
                cursorCol = 0
                lineFeed()
            }
            grid[cursorRow][cursorCol] = ch
            cursorCol += 1
        }
    }

    private mutating func lineFeed() {
        if cursorRow + 1 < rows {
            cursorRow += 1
        } else {
            grid.removeFirst()
            grid.append(Array(repeating: " ", count: cols))
        }
    }

    private mutating func handleCSI(final: Character, params: String) -> Data? {
        let isPrivate = params.hasPrefix("?")
        let stripped = isPrivate ? String(params.dropFirst()) : params
        let nums: [Int] = stripped.isEmpty
            ? []
            : stripped.split(separator: ";", omittingEmptySubsequences: false).map { Int($0) ?? 0 }

        if isPrivate {
            switch final {
            case "h":
                if nums.contains(1049) || nums.contains(47) || nums.contains(1047) {
                    enterAlternateScreen()
                }
                if nums.contains(2004) {
                    isBracketedPasteEnabled = true
                }
            case "l":
                if nums.contains(1049) || nums.contains(47) || nums.contains(1047) {
                    exitAlternateScreen()
                }
                if nums.contains(2004) {
                    isBracketedPasteEnabled = false
                }
            default:
                break
            }
            return nil
        }

        switch final {
        case "H", "f": // CUP / HVP
            let r = max(1, nums.first ?? 1) - 1
            let c = max(1, nums.count > 1 ? nums[1] : 1) - 1
            cursorRow = min(r, rows - 1)
            cursorCol = min(c, cols - 1)
        case "A": // CUU
            cursorRow = max(0, cursorRow - max(1, nums.first ?? 1))
        case "B": // CUD
            cursorRow = min(rows - 1, cursorRow + max(1, nums.first ?? 1))
        case "C": // CUF
            cursorCol = min(cols - 1, cursorCol + max(1, nums.first ?? 1))
        case "D": // CUB
            cursorCol = max(0, cursorCol - max(1, nums.first ?? 1))
        case "G": // CHA
            cursorCol = min(cols - 1, max(1, nums.first ?? 1) - 1)
        case "d": // VPA
            cursorRow = min(rows - 1, max(1, nums.first ?? 1) - 1)
        case "J": // ED
            let mode = nums.first ?? 0
            switch mode {
            case 0:
                clearLineFrom(row: cursorRow, col: cursorCol)
                if cursorRow + 1 < rows {
                    for r in (cursorRow + 1)..<rows {
                        grid[r] = Array(repeating: " ", count: cols)
                    }
                }
            case 1:
                for r in 0..<cursorRow {
                    grid[r] = Array(repeating: " ", count: cols)
                }
                for c in 0...min(cursorCol, cols - 1) {
                    grid[cursorRow][c] = " "
                }
            case 2, 3:
                grid = Self.blankGrid(rows: rows, cols: cols)
            default:
                break
            }
        case "K": // EL
            let mode = nums.first ?? 0
            switch mode {
            case 0:
                clearLineFrom(row: cursorRow, col: cursorCol)
            case 1:
                for c in 0...min(cursorCol, cols - 1) {
                    grid[cursorRow][c] = " "
                }
            case 2:
                grid[cursorRow] = Array(repeating: " ", count: cols)
            default:
                break
            }
        case "n": // DSR cursor position report
            if nums.first == 6 {
                let report = "\u{1B}[\(cursorRow + 1);\(cursorCol + 1)R"
                return Data(report.utf8)
            }
        default:
            break
        }
        return nil
    }

    private mutating func clearLineFrom(row: Int, col: Int) {
        guard row >= 0 && row < rows else { return }
        for c in max(0, col)..<cols {
            grid[row][c] = " "
        }
    }

    private mutating func enterAlternateScreen() {
        guard !isAlternateScreen else { return }
        savedGrid = grid
        savedCursor = (cursorRow, cursorCol)
        isAlternateScreen = true
        grid = Self.blankGrid(rows: rows, cols: cols)
        cursorRow = 0
        cursorCol = 0
    }

    private mutating func exitAlternateScreen() {
        guard isAlternateScreen else { return }
        isAlternateScreen = false
        if let saved = savedGrid {
            // Restore saved contents into a fresh grid sized to the *current* dimensions so
            // resizing while in alternate screen can never cause out-of-bounds indexing.
            var restored = Self.blankGrid(rows: rows, cols: cols)
            let copyRows = min(saved.count, rows)
            for r in 0..<copyRows {
                let copyCols = min(saved[r].count, cols)
                for c in 0..<copyCols {
                    restored[r][c] = saved[r][c]
                }
            }
            grid = restored
        }
        cursorRow = min(savedCursor.0, rows - 1)
        cursorCol = min(savedCursor.1, cols - 1)
        savedGrid = nil
    }

    private static func blankGrid(rows: Int, cols: Int) -> [[Character]] {
        Array(repeating: Array(repeating: " ", count: cols), count: rows)
    }
}
