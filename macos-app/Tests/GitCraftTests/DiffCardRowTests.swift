import AppKit
import SwiftUI
import XCTest
@testable import GitCraft

@MainActor
final class DiffCardRowTests: XCTestCase {
    private var window: NSWindow?

    override func tearDown() async throws {
        window?.close()
        window = nil
    }

    private func line(_ index: Int, long: Bool = false) -> DiffRow {
        DiffRow(
            kind: "context", text: "line \(index) " + String(repeating: "x", count: long ? 300 : 0),
            oldLine: UInt32(index), newLine: UInt32(index), spans: [])
    }

    private func rows(_ count: Int) -> [DiffRow] {
        (0..<count).map { line($0, long: $0 == 0) }
    }

    private func diff(_ rows: [DiffRow], _ cards: [DiffCard], height: CGFloat = 40) -> DiffTableView {
        DiffTableView(
            rows: rows, revision: Self.revision, cards: cards,
            cardView: { id in AnyView(Text(id).frame(height: height)) })
    }

    private static let revision = UUID()

    private func show(_ view: DiffTableView) -> (NSHostingView<DiffTableView>, NSScrollView, NSTableView) {
        let host = NSHostingView(rootView: view)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 500, height: 200), styleMask: [.titled, .resizable],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = host
        self.window = window
        settle(host)
        let scroll = find(NSScrollView.self, in: host)!
        return (host, scroll, scroll.documentView as! NSTableView)
    }

    private func settle(_ view: NSView) {
        for _ in 0..<5 {
            view.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
    }

    private func find<T: NSView>(_ type: T.Type, in view: NSView) -> T? {
        if let found = view as? T { return found }
        return view.subviews.lazy.compactMap { self.find(type, in: $0) }.first
    }

    func testCardsComeAfterTheirRowsAndTheTopOnesFirst() {
        let items = DiffTableView.items(rows: 3, cards: [
            DiffCard(id: "top", afterRow: -1, revision: 0), DiffCard(id: "a", afterRow: 1, revision: 0),
            DiffCard(id: "b", afterRow: 1, revision: 0), DiffCard(id: "end", afterRow: 2, revision: 0),
        ])

        XCTAssertEqual(items, [
            .card("top"), .line(0), .line(1), .card("a"), .card("b"), .line(2), .card("end"),
        ])
    }

    func testACardPastTheLastRowIsStillShown() {
        let items = DiffTableView.items(rows: 1, cards: [DiffCard(id: "far", afterRow: 9, revision: 0)])

        XCTAssertEqual(items, [.line(0), .card("far")])
    }

    func testADiffWithoutCardsIsOnlyItsLines() {
        let (_, _, table) = show(DiffTableView(rows: rows(5)))

        XCTAssertEqual(table.numberOfRows, 5)
        XCTAssertEqual((0..<5).map { table.rect(ofRow: $0).height }, Array(repeating: 20, count: 5))
    }

    /// The diff and the visible width can change in one update, before the table has the new
    /// rows. Nothing may then be asked of rows it does not have yet.
    func testNewRowsAndCardsArriveTogetherWithANewWidth() {
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 500, height: 200))
        let table = NSTableView()
        table.addTableColumn(NSTableColumn(identifier: NSUserInterfaceItemIdentifier("diff")))
        let coordinator = DiffTableView.Coordinator(rows: rows(1))
        table.dataSource = coordinator
        table.delegate = coordinator
        scroll.documentView = table
        table.reloadData()
        coordinator.cardView = { id in AnyView(Text(id).frame(height: 40)) }

        coordinator.show(
            rows: rows(30), revision: UUID(), cards: [DiffCard(id: "c", afterRow: 20, revision: 1)],
            scrollView: scroll, table: table)

        XCTAssertEqual(table.numberOfRows, 31)
        XCTAssertEqual(table.rect(ofRow: 21).height, 40, accuracy: 1)
    }

    func testACardTakesTheHeightOfItsViewAndFollowsItsRevision() {
        let lines = rows(3)
        let (host, _, table) = show(diff(lines, [DiffCard(id: "c", afterRow: 0, revision: 1)]))
        XCTAssertEqual(table.numberOfRows, 4)
        XCTAssertEqual(table.rect(ofRow: 1).height, 40, accuracy: 1)
        XCTAssertEqual(table.rect(ofRow: 2).height, 20)

        host.rootView = diff(lines, [DiffCard(id: "c", afterRow: 0, revision: 2)], height: 90)
        settle(host)

        XCTAssertEqual(table.rect(ofRow: 1).height, 90, accuracy: 1)
    }

    func testACardStaysInViewWhileTheCodeScrollsSideways() throws {
        let (host, scroll, table) = show(diff(rows(3), [DiffCard(id: "c", afterRow: 0, revision: 1)]))
        let card = try XCTUnwrap(table.view(atColumn: 0, row: 1, makeIfNecessary: true) as? DiffCardCellView)
        let visible = scroll.contentView.bounds.width
        XCTAssertEqual(card.content.frame.width, visible, accuracy: 1)

        scroll.contentView.scroll(to: NSPoint(x: 300, y: 0))
        scroll.reflectScrolledClipView(scroll.contentView)
        settle(host)

        let frame = card.content.convert(card.content.bounds, to: scroll.contentView)
        XCTAssertEqual(frame.minX, scroll.contentView.bounds.minX, accuracy: 1)

        window?.setContentSize(NSSize(width: 350, height: 200))
        settle(host)
        XCTAssertEqual(card.content.frame.width, scroll.contentView.bounds.width, accuracy: 1)
    }

    private func jumping(_ rows: [DiffRow], _ cards: [DiffCard], to jump: DiffJump?) -> DiffTableView {
        var view = diff(rows, cards)
        view.jump = jump
        return view
    }

    /// Whether the card's row is on screen, with some of the lines it is about above it.
    private func assertShows(
        row: Int, of table: NSTableView, in scroll: NSScrollView,
        file: StaticString = #filePath, line: UInt = #line
    ) {
        let visible = scroll.contentView.bounds
        let card = table.rect(ofRow: row)
        XCTAssertGreaterThanOrEqual(card.minY, visible.minY + 40, file: file, line: line)
        XCTAssertLessThanOrEqual(card.maxY, visible.maxY, file: file, line: line)
    }

    func testAJumpBringsItsCardIntoViewOncePerRequest() {
        let lines = rows(300)
        let cards = [DiffCard(id: "far", afterRow: 200, revision: 1)]
        let jump = DiffJump(cardID: "far", token: UUID())
        let (host, scroll, table) = show(jumping(lines, cards, to: jump))
        assertShows(row: 201, of: table, in: scroll)

        scroll.contentView.scroll(to: .zero)
        scroll.reflectScrolledClipView(scroll.contentView)
        host.rootView = jumping(lines, cards, to: jump)
        settle(host)
        XCTAssertEqual(scroll.contentView.bounds.origin.y, 0, accuracy: 1, "left where it was scrolled")

        host.rootView = jumping(lines, cards, to: DiffJump(cardID: "far", token: UUID()))
        settle(host)
        assertShows(row: 201, of: table, in: scroll)
    }

    func testAJumpThatArrivesWithANewDiffGoesToItsCard() {
        let (host, scroll, table) = show(jumping(rows(3), [], to: nil))
        var next = jumping(
            rows(120), [DiffCard(id: "c", afterRow: 90, revision: 1)],
            to: DiffJump(cardID: "c", token: UUID()))
        next.revision = UUID()

        host.rootView = next
        settle(host)

        assertShows(row: 91, of: table, in: scroll)
    }

    func testACardAtTheTopLeavesTheDiffAtTheTop() {
        let cards = [DiffCard(id: "top", afterRow: -1, revision: 1)]
        let (_, scroll, _) = show(jumping(rows(100), cards, to: DiffJump(cardID: "top", token: UUID())))

        XCTAssertEqual(scroll.contentView.bounds.origin.y, 0, accuracy: 1)
    }

    /// Opening hidden lines replaces the diff's rows. The reader stays where they were.
    func testADiffWithMoreRowsKeepsTheScrollPosition() {
        let (host, scroll, _) = show(diff(rows(60), [DiffCard(id: "a", afterRow: 2, revision: 1)]))
        scroll.contentView.scroll(to: NSPoint(x: 0, y: 300))
        scroll.reflectScrolledClipView(scroll.contentView)
        settle(host)

        var longer = diff(rows(90), [DiffCard(id: "a", afterRow: 2, revision: 1)])
        longer.revision = UUID()
        host.rootView = longer
        settle(host)

        XCTAssertEqual(scroll.contentView.bounds.origin.y, 300, accuracy: 2)
    }

    func testOpeningACardOrAddingOneKeepsTheScrollPosition() {
        let lines = rows(60)
        let first = DiffCard(id: "a", afterRow: 2, revision: 1)
        let (host, scroll, table) = show(diff(lines, [first]))
        scroll.contentView.scroll(to: NSPoint(x: 0, y: 400))
        scroll.reflectScrolledClipView(scroll.contentView)
        settle(host)
        let before = scroll.contentView.bounds.origin.y
        XCTAssertGreaterThan(before, 0)

        host.rootView = diff(lines, [DiffCard(id: "a", afterRow: 2, revision: 2)], height: 41)
        settle(host)
        XCTAssertEqual(scroll.contentView.bounds.origin.y, before, accuracy: 2)

        host.rootView = diff(lines, [first, DiffCard(id: "b", afterRow: 50, revision: 1)])
        settle(host)
        XCTAssertEqual(table.numberOfRows, 62)
        XCTAssertEqual(scroll.contentView.bounds.origin.y, before, accuracy: 2)
    }

    // MARK: - typing in a card

    private func replyCard(_ id: String, draft: ReviewDraft, blocked: String?) -> AnyView {
        AnyView(ReviewCommentCard(
            card: ReviewCardModel(
                id: id, place: "line 1", severity: .low, title: "T", body: "B", suggestion: nil,
                isNew: false, resolvedBy: nil, resolvedReason: nil, note: nil),
            isOpen: true, isSaving: false,
            reply: ReviewCardReply(
                draft: draft, agentName: "Claude Code", aiEnabled: true, blocked: blocked,
                isPosting: false, answering: nil, failure: nil,
                onPost: {}, onAskAgain: {}, onCancel: {}),
            onToggle: {}, onSetStatus: {}))
    }

    private func replies(
        _ drafts: [String: ReviewDraft], revision: Int, blocked: String? = nil
    ) -> DiffTableView {
        DiffTableView(
            rows: rows(3), revision: Self.revision,
            cards: [DiffCard(id: "a", afterRow: 0, revision: revision),
                    DiffCard(id: "b", afterRow: 1, revision: revision)],
            cardView: { id in self.replyCard(id, draft: drafts[id]!, blocked: blocked) })
    }

    private func box(_ table: NSTableView, row: Int) throws -> NSTextView {
        let cell = try XCTUnwrap(table.view(atColumn: 0, row: row, makeIfNecessary: true))
        return try XCTUnwrap(find(NSTextView.self, in: cell))
    }

    func testAReplyBoxInTheDiffTakesTheKeyboard() throws {
        TestWindows.keepOutOfSight()
        let drafts = ["a": ReviewDraft(), "b": ReviewDraft()]
        let (host, _, table) = show(replies(drafts, revision: 0))
        window?.setContentSize(NSSize(width: 600, height: 600))
        settle(host)
        let text = try box(table, row: 1)

        XCTAssertTrue(table.validateProposedFirstResponder(text, for: nil))
        XCTAssertTrue(try XCTUnwrap(window).makeFirstResponder(text))
        text.insertText("hello", replacementRange: NSRange(location: 0, length: 0))
        settle(host)

        XCTAssertEqual(drafts["a"]?.text, "hello")
        XCTAssertEqual(drafts["b"]?.text, "")
    }

    func testDiffsWithoutCardsRefuseAsBefore() throws {
        let (_, _, table) = show(DiffTableView(rows: rows(3)))
        let cell = try XCTUnwrap(table.view(atColumn: 0, row: 1, makeIfNecessary: true))
        let label = try XCTUnwrap(find(NSTextField.self, in: cell))
        let plain = NSTableView()

        XCTAssertEqual(
            table.validateProposedFirstResponder(label, for: nil),
            plain.validateProposedFirstResponder(label, for: nil))
    }

    /// Another reply starting changes what every card says, not just its own.
    func testRedrawingTheCardsKeepsTheKeyboard() throws {
        TestWindows.keepOutOfSight()
        let drafts = ["a": ReviewDraft(), "b": ReviewDraft()]
        let (host, _, table) = show(replies(drafts, revision: 0))
        window?.setContentSize(NSSize(width: 600, height: 600))
        settle(host)
        let text = try box(table, row: 1)
        XCTAssertTrue(try XCTUnwrap(window).makeFirstResponder(text))
        text.insertText("half", replacementRange: NSRange(location: 0, length: 0))
        let before = table.rect(ofRow: 1).height

        host.rootView = replies(drafts, revision: 1, blocked: "The reviewer is answering another reply.")
        settle(host)

        XCTAssertTrue(window?.firstResponder === text)
        XCTAssertGreaterThan(table.rect(ofRow: 1).height, before, "the reason has a line of its own")
        XCTAssertEqual(drafts["a"]?.text, "half")
    }
}
