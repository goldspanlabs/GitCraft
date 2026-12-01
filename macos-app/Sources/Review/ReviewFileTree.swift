/// A review's files as the app's file tree takes them.
enum ReviewFileTree {
    static func changes(_ files: [ReviewViewFile]) -> [FileChange] {
        files.map { FileChange(path: $0.path, status: status(of: $0), staged: false) }
    }

    /// The files the tree lists: those with comments, resolved ones included. With no comment
    /// anywhere there is nothing to narrow to, and the whole diff stays readable.
    static func shown(_ files: [ReviewViewFile], hasOutside: Bool) -> [ReviewViewFile] {
        let commented = files.filter { $0.totalComments > 0 }
        return commented.isEmpty && !hasOutside ? files : commented
    }

    /// The file at the top of the tree.
    static func firstPath(_ files: [ReviewViewFile]) -> String? {
        FileTree.files(in: changes(files)).first?.path
    }

    /// What an up (`delta` < 0) or down arrow selects, following the tree as it is drawn and
    /// then the entry for comments outside the diff. Nil when there is nothing that way.
    static func path(
        movingBy delta: Int, from selected: String?, in files: [ReviewViewFile], hasOutside: Bool,
        collapsed: Set<String>
    ) -> String? {
        let tree = FileTree.List(changes: changes(files), collapsedFolderPaths: collapsed)
        if selected == ReviewResults.outsidePath {
            // Up from there is the last file showing.
            return delta < 0
                ? FileTree.files(in: tree.changes, collapsedFolderPaths: collapsed).last?.path : nil
        }
        if let next = FileTree.file(movingBy: delta, through: [tree], from: { $0.path == selected }) {
            return next.path
        }
        return delta > 0 && hasOutside ? ReviewResults.outsidePath : nil
    }

    /// The diff's header lines say whether a file is new or gone. A file whose changes were
    /// left out has none, and shows as modified.
    private static func status(of file: ReviewViewFile) -> String {
        // The line that says so comes before the first hunk.
        for row in file.rows.prefix(while: { $0.kind == "header" }) {
            if row.text.hasPrefix("new file mode") { return "A" }
            if row.text.hasPrefix("deleted file mode") { return "D" }
        }
        return "M"
    }
}
