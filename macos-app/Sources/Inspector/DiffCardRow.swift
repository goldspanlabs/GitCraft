import AppKit
import SwiftUI

/// A card between two lines of a diff, such as a review comment.
struct DiffCard: Equatable {
    let id: String
    /// The row it comes after, or -1 for the top.
    let afterRow: Int
    /// Changes whenever the card would draw differently.
    let revision: Int
}

/// A request to scroll the diff to a card. A new token asks again.
struct DiffJump: Equatable {
    let cardID: String
    let token: UUID
}

/// A diff's table. A click in a card goes to what is in the card, such as its reply box, though
/// the diff's rows cannot be selected.
final class DiffNSTableView: NSTableView {
    override func validateProposedFirstResponder(_ responder: NSResponder, for event: NSEvent?) -> Bool {
        var view = responder as? NSView
        while let current = view, current !== self {
            if current is DiffCardCellView { return true }
            view = current.superview
        }
        return super.validateProposedFirstResponder(responder, for: event)
    }
}

/// The table row holding a card. The card is as wide as what is visible and stays there while
/// the code scrolls sideways.
final class DiffCardCellView: NSView {
    let content = NSHostingView(rootView: AnyView(EmptyView()))
    private var view = AnyView(EmptyView())

    var offset: CGFloat = 0 {
        didSet { place() }
    }

    var cardWidth: CGFloat = 0 {
        didSet {
            guard abs(cardWidth - oldValue) > 0.5 else { return }
            draw()
        }
    }

    init(view: AnyView, width: CGFloat, offset: CGFloat) {
        super.init(frame: .zero)
        self.view = view
        self.offset = offset
        cardWidth = width
        // The table decides the height, from a measurement of its own.
        content.sizingOptions = []
        addSubview(content)
        draw()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    /// The height `view` needs at `width`.
    @MainActor
    static func height(of view: AnyView, width: CGFloat) -> CGFloat {
        let sized = view.frame(width: width, alignment: .topLeading)
            .fixedSize(horizontal: false, vertical: true)
        return ceil(NSHostingController(rootView: sized)
            .sizeThatFits(in: CGSize(width: width, height: 100_000)).height)
    }

    /// Draws the card again in place, so that what is being typed in it keeps the keyboard.
    func show(_ view: AnyView) {
        self.view = view
        draw()
    }

    private func draw() {
        content.rootView = AnyView(view.frame(width: cardWidth, alignment: .topLeading))
        place()
    }

    private func place() {
        content.frame = NSRect(x: offset, y: 0, width: cardWidth, height: bounds.height)
    }

    override func layout() {
        super.layout()
        place()
    }
}
