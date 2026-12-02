import Foundation

/// VT100/xterm-compatible screen-buffer terminal emulator for the built-in PTY surface.
///
/// Handles cursor movement (`CUP`/`HVP`/`CUU`/`CUD`/`CUF`/`CUB`/`CNL`/`CPL`/`CHA`/`VPA`),
/// erase & edit operations (`ED`/`EL`/`ECH`/`ICH`/`DCH`/`IL`/`DL`/`REP`), scroll regions
/// (`DECSTBM`/`SU`/`SD`/`RI`), deferred line wrap (`xenl`), alternate screen buffer
/// (`?1049h`/`?1049l`), bracketed paste mode (`?2004h`/`?2004l`), and DSR (`CSI 6n`) cursor
/// position queries so full-screen TUI coding agents (`claude`, `opencode`, `agy`, `vim`)
/// render cleanly when `GhosttyKit.xcframework` is not bundled.
struct TerminalScreenBuffer {
    private enum ParseState {
        case ground
        case esc
        case escIntermediate // 3-byte sequences like `ESC ( B` (charset designation)
        case csi
        case stringSkip      // OSC / DCS / APC / PM / SOS payloads until BEL or ST (`ESC \`)
        case stringSkipEsc
    }

    private(set) var cols: Int
    private(set) var rows: Int
    /// Tracks DEC private mode 2004 (`CSI ?2004h` / `CSI ?2004l`) negotiated by the child shell/TUI.
    private(set) var isBracketedPasteEnabled = false

    private var grid: [[Character]]
    private var cursorRow = 0
    private var cursorCol = 0
    /// VT100 deferred wrap (`xenl`): set when writing into the rightmost column (`cols - 1`).
    private var pendingWrap = false
    /// Active scroll region (`0...rows-1`, inclusive).
    private var scrollTop = 0
    private var scrollBottom: Int
    /// Last printed graphic character (for `CSI <n> b` REP).
    private var lastPrintedChar: Character = " "
    /// Saved cursor for `ESC 7`/`8` and `CSI s`/`u`.
    private var decSavedCursor: (row: Int, col: Int) = (0, 0)

    // Saved primary screen when alternate screen (?1049h / ?47h) is active.
    private var isAlternateScreen = false
    private var savedGrid: [[Character]]?
    private var savedAltCursor: (row: Int, col: Int) = (0, 0)

    private var state: ParseState = .ground
    private var csiParams = ""

    init(cols: Int = 100, rows: Int = 28) {
        self.cols = max(10, cols)
        self.rows = max(4, rows)
        self.scrollBottom = self.rows - 1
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
        scrollTop = 0
        scrollBottom = rows - 1
        cursorRow = min(cursorRow, rows - 1)
        cursorCol = min(cursorCol, cols - 1)
        pendingWrap = false
    }

    mutating func clear() {
        grid = Self.blankGrid(rows: rows, cols: cols)
        cursorRow = 0
        cursorCol = 0
        pendingWrap = false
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
                handleEscape(ch)
            case .escIntermediate:
                state = .ground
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
            case .stringSkip:
                if ch == "\u{07}" {
                    state = .ground
                } else if ch == "\u{1B}" {
                    state = .stringSkipEsc
                }
            case .stringSkipEsc:
                if ch == "\\" {
                    state = .ground
                } else if ch == "]" || ch == "P" || ch == "_" || ch == "^" || ch == "X" {
                    state = .stringSkip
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

    private mutating func handleEscape(_ ch: Character) {
        switch ch {
        case "[":
            csiParams = ""
            state = .csi
        case "]", "P", "_", "^", "X":
            // OSC, DCS, APC, PM, SOS string payloads — skip until BEL or ST (`ESC \`).
            state = .stringSkip
        case "(", ")", "*", "+", "#":
            // 3-byte sequences such as G0/G1 charset selection (`ESC ( B`).
            state = .escIntermediate
        case "7": // DECSC
            decSavedCursor = (cursorRow, cursorCol)
            state = .ground
        case "8": // DECRC
            cursorRow = min(decSavedCursor.row, rows - 1)
            cursorCol = min(decSavedCursor.col, cols - 1)
            pendingWrap = false
            state = .ground
        case "D": // IND (Index)
            pendingWrap = false
            lineFeed()
            state = .ground
        case "E": // NEL (Next Line)
            pendingWrap = false
            cursorCol = 0
            lineFeed()
            state = .ground
        case "M": // RI (Reverse Index)
            pendingWrap = false
            reverseIndex()
            state = .ground
        case "c": // RIS full reset
            grid = Self.blankGrid(rows: rows, cols: cols)
            cursorRow = 0
            cursorCol = 0
            pendingWrap = false
            scrollTop = 0
            scrollBottom = rows - 1
            isBracketedPasteEnabled = false
            state = .ground
        default:
            state = .ground
        }
    }

    private mutating func handleGround(_ ch: Character) {
        switch ch {
        case "\u{1B}":
            state = .esc
        case "\r\n":
            // Swift groups CRLF into a single extended grapheme cluster `Character`.
            pendingWrap = false
            cursorCol = 0
            lineFeed()
        case "\r":
            pendingWrap = false
            cursorCol = 0
        case "\n", "\u{0B}", "\u{0C}":
            pendingWrap = false
            lineFeed()
        case "\u{08}": // BS
            pendingWrap = false
            cursorCol = max(0, cursorCol - 1)
        case "\t":
            pendingWrap = false
            let nextTab = ((cursorCol / 8) + 1) * 8
            cursorCol = min(cols - 1, nextTab)
        case "\u{07}": // BEL
            break
        default:
            if let scalar = ch.unicodeScalars.first, scalar.value < 0x20 || scalar.value == 0x7F {
                return
            }
            putChar(ch)
        }
    }

    private mutating func putChar(_ ch: Character) {
        if pendingWrap {
            pendingWrap = false
            cursorCol = 0
            lineFeed()
        }
        grid[cursorRow][cursorCol] = ch
        lastPrintedChar = ch
        if cursorCol + 1 < cols {
            cursorCol += 1
        } else {
            pendingWrap = true
        }
    }

    private mutating func lineFeed() {
        if cursorRow == scrollBottom {
            scrollUpRegion(lines: 1)
        } else if cursorRow + 1 < rows {
            cursorRow += 1
        }
    }

    private mutating func reverseIndex() {
        if cursorRow == scrollTop {
            scrollDownRegion(lines: 1)
        } else if cursorRow > 0 {
            cursorRow -= 1
        }
    }

    private mutating func scrollUpRegion(lines count: Int, from top: Int? = nil) {
        let topRow = max(0, min(top ?? scrollTop, scrollBottom))
        let n = max(1, min(count, scrollBottom - topRow + 1))
        if n < scrollBottom - topRow + 1 {
            for r in topRow...(scrollBottom - n) {
                grid[r] = grid[r + n]
            }
        }
        for r in (scrollBottom - n + 1)...scrollBottom {
            grid[r] = Array(repeating: " ", count: cols)
        }
    }

    private mutating func scrollDownRegion(lines count: Int, from top: Int? = nil) {
        let topRow = max(0, min(top ?? scrollTop, scrollBottom))
        let n = max(1, min(count, scrollBottom - topRow + 1))
        for r in stride(from: scrollBottom, through: topRow + n, by: -1) {
            grid[r] = grid[r - n]
        }
        for r in topRow..<(topRow + n) {
            grid[r] = Array(repeating: " ", count: cols)
        }
    }

    private mutating func handleCSI(final: Character, params: String) -> Data? {
        let isPrivate = params.hasPrefix("?")
        let isSecondary = params.hasPrefix(">") || params.hasPrefix("<") || params.hasPrefix("=")
        if isSecondary {
            return nil
        }
        let stripped = isPrivate ? String(params.dropFirst()) : params
        // Ignore intermediate bytes like `!` or ` ` (e.g. DECSCUSR `CSI 2 SP q`).
        let numericPart = stripped.filter { $0.isNumber || $0 == ";" }
        let nums: [Int] = numericPart.isEmpty
            ? []
            : numericPart.split(separator: ";", omittingEmptySubsequences: false).map { Int($0) ?? 0 }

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
            pendingWrap = false
        case "A": // CUU
            cursorRow = max(0, cursorRow - max(1, nums.first ?? 1))
            pendingWrap = false
        case "B": // CUD
            cursorRow = min(rows - 1, cursorRow + max(1, nums.first ?? 1))
            pendingWrap = false
        case "C": // CUF
            cursorCol = min(cols - 1, cursorCol + max(1, nums.first ?? 1))
            pendingWrap = false
        case "D": // CUB
            cursorCol = max(0, cursorCol - max(1, nums.first ?? 1))
            pendingWrap = false
        case "E": // CNL (Cursor Next Line)
            cursorRow = min(rows - 1, cursorRow + max(1, nums.first ?? 1))
            cursorCol = 0
            pendingWrap = false
        case "F": // CPL (Cursor Previous Line)
            cursorRow = max(0, cursorRow - max(1, nums.first ?? 1))
            cursorCol = 0
            pendingWrap = false
        case "G", "`": // CHA / HPA
            cursorCol = min(cols - 1, max(1, nums.first ?? 1) - 1)
            pendingWrap = false
        case "d": // VPA
            cursorRow = min(rows - 1, max(1, nums.first ?? 1) - 1)
            pendingWrap = false
        case "J": // ED
            pendingWrap = false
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
            pendingWrap = false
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
        case "X": // ECH (Erase Characters)
            pendingWrap = false
            let n = max(1, nums.first ?? 1)
            let end = min(cols, cursorCol + n)
            for c in cursorCol..<end {
                grid[cursorRow][c] = " "
            }
        case "@": // ICH (Insert Characters)
            pendingWrap = false
            let n = max(1, min(nums.first ?? 1, cols - cursorCol))
            for c in stride(from: cols - 1, through: cursorCol + n, by: -1) {
                grid[cursorRow][c] = grid[cursorRow][c - n]
            }
            for c in cursorCol..<(cursorCol + n) {
                grid[cursorRow][c] = " "
            }
        case "P": // DCH (Delete Characters)
            pendingWrap = false
            let n = max(1, min(nums.first ?? 1, cols - cursorCol))
            for c in cursorCol..<(cols - n) {
                grid[cursorRow][c] = grid[cursorRow][c + n]
            }
            for c in (cols - n)..<cols {
                grid[cursorRow][c] = " "
            }
        case "L": // IL (Insert Lines)
            pendingWrap = false
            if cursorRow >= scrollTop && cursorRow <= scrollBottom {
                scrollDownRegion(lines: max(1, nums.first ?? 1), from: cursorRow)
                cursorCol = 0
            }
        case "M": // DL (Delete Lines)
            pendingWrap = false
            if cursorRow >= scrollTop && cursorRow <= scrollBottom {
                scrollUpRegion(lines: max(1, nums.first ?? 1), from: cursorRow)
                cursorCol = 0
            }
        case "S": // SU (Scroll Up)
            scrollUpRegion(lines: max(1, nums.first ?? 1))
        case "T": // SD (Scroll Down)
            scrollDownRegion(lines: max(1, nums.first ?? 1))
        case "r": // DECSTBM (Set Top and Bottom Margins)
            let top = max(1, nums.first ?? 1) - 1
            let bottom = min(rows, nums.count > 1 && nums[1] > 0 ? nums[1] : rows) - 1
            if top < bottom {
                scrollTop = top
                scrollBottom = bottom
            } else {
                scrollTop = 0
                scrollBottom = rows - 1
            }
            cursorRow = 0
            cursorCol = 0
            pendingWrap = false
        case "b": // REP (Repeat preceding graphic character)
            let n = max(1, min(nums.first ?? 1, cols * rows))
            let ch = lastPrintedChar
            for _ in 0..<n {
                putChar(ch)
            }
        case "s": // SCOSC (Save Cursor)
            decSavedCursor = (cursorRow, cursorCol)
        case "u": // SCORC (Restore Cursor)
            cursorRow = min(decSavedCursor.row, rows - 1)
            cursorCol = min(decSavedCursor.col, cols - 1)
            pendingWrap = false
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
        savedAltCursor = (cursorRow, cursorCol)
        isAlternateScreen = true
        grid = Self.blankGrid(rows: rows, cols: cols)
        cursorRow = 0
        cursorCol = 0
        pendingWrap = false
        scrollTop = 0
        scrollBottom = rows - 1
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
        cursorRow = min(savedAltCursor.row, rows - 1)
        cursorCol = min(savedAltCursor.col, cols - 1)
        pendingWrap = false
        scrollTop = 0
        scrollBottom = rows - 1
        savedGrid = nil
    }

    private static func blankGrid(rows: Int, cols: Int) -> [[Character]] {
        Array(repeating: Array(repeating: " ", count: cols), count: rows)
    }
}
