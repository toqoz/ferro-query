import Foundation
import SwiftUI
import WhitQuery
import WhitRestore

@main @MainActor
struct CatalogApp: App {
    var body: some Scene {
        WindowGroup {
            RestorationHost(initial: CatalogNavigation()) { session in
                DirectoryEntry().visitScope(session.navigation.directory, in: session)
            }
        }
    }
}

private struct CatalogNavigation: Codable, Equatable, Sendable {
    var directory = VisitID()
}

@MainActor
private struct DirectoryEntry: View {
    @RestorableState("search") private var text = ""
    @RestorableState("directory-position") private var position: DirectoryPosition? = nil

    var body: some View {
        DirectoryScreen(text: $text, checkpoint: $position)
    }
}

// Only cache public sample rows here. Search and cursor live in the separate visit checkpoint.
private enum LaunchRows {
    static let file = URL.cachesDirectory.appending(path: "demo-directory-v1.json")
    static func restore() async -> [ProductRow]? {
        guard let bytes = try? Data(contentsOf: file), bytes.count < 4096,
              let ids = try? JSONDecoder().decode([UInt32].self, from: bytes),
              ids.first == 100500, ids.count <= 40, Set(ids).count == ids.count else { return nil }
        return ids.map { ProductRow(id: $0, name: "Product \($0)") }
    }
    static func save(_ rows: [ProductRow]) async {
        guard let start = rows.firstIndex(where: { $0.id == 100500 }) else { return }
        let ids = rows[start...].prefix(40).map(\.id)
        try? JSONEncoder().encode(ids).write(to: file, options: .atomic)
    }
}

@MainActor @Observable
private final class Launch {
    var session: CatalogSession?
    var manual: ManualDirectory?
    var details: DetailQueries?
    var prepend: PrependAction?

    func connect(_ key: String) async throws -> DirectoryModel {
        let session = await Task.detached(priority: .userInitiated) { CatalogSession.demo() }.value
        try Task.checkCancellation()
        self.session = session
        details = DetailQueries(session.details())
        prepend = PrependAction(session.prepend())
        if ProcessInfo.processInfo.arguments.contains("-manual") {
            let source = ManualDirectory(session)
            manual = source
            return source.observed()
        }
        return DirectoryQueries(session.directory()).observed(key, anchor: 100500, debounceMs: 0)
    }
}

@MainActor
private struct DirectoryScreen: View {
    @State private var model: DirectoryModel
    @State private var launch: Launch
    @Binding private var text: String
    @Binding private var checkpoint: DirectoryPosition?
    @State private var selected: ProductRow?

    init(text: Binding<String>, checkpoint: Binding<DirectoryPosition?>) {
        let launch = Launch()
        let initial = text.wrappedValue
        _text = text
        _checkpoint = checkpoint
        _launch = State(initialValue: launch)
        _model = State(initialValue: DirectoryModel(key: initial, restore: {
            initial.isEmpty ? await LaunchRows.restore() : nil
        }) { key in
            try await launch.connect(key)
        })
    }

    var body: some View {
        NavigationStack {
            InfiniteQueryList(model, id: \.id, restoring: $checkpoint) { row in
                Button {
                    guard let details = launch.details, !model.isPlaceholderData else { return }
                    details.prefetch(row.id)
                    selected = row
                } label: {
                    HStack {
                        Text(row.name)
                        Spacer()
                        Text(String(row.id)).foregroundStyle(.secondary)
                    }
                    .frame(minHeight: 48)
                    .contentShape(Rectangle())
                    .padding(.horizontal)
                }
                .buttonStyle(.plain)
            }
            .navigationTitle("Catalog")
            .searchable(text: $text)
            .task(id: text) {
                do { try await Task.sleep(for: .milliseconds(80)) } catch { return }
                model.key = text
            }
            .task(id: model.revision) {
                if model.key.isEmpty, !model.isPreviousData, model.revision != nil, let rows = model.data {
                    await LaunchRows.save(rows)
                }
            }
            .toolbar {
                if let prepend = launch.prepend {
                    Button("Sync +10") { Task { try await prepend(10); launch.manual?.refresh() } }
                        .disabled(prepend.isRunning)
                }
            }
            .sheet(isPresented: Binding(get: { selected != nil }, set: { if !$0 { selected = nil } }), onDismiss: { launch.manual?.refresh() }) {
                if let row = selected, let details = launch.details, let session = launch.session {
                    Editor(row: row, details: details, command: session.rename())
                }
            }
        }
    }
}

@MainActor
private struct Editor: View {
    @Environment(\.dismiss) private var dismiss
    @State private var detail: DetailModel
    @State private var rename: RenameProductAction
    @State private var name: String

    init(row: ProductRow, details: DetailQueries, command: RenameProductCommand) {
        _detail = State(initialValue: details.observed(row.id, placeholder: row.name))
        _rename = State(initialValue: RenameProductAction(command))
        _name = State(initialValue: row.name)
    }

    var body: some View {
        Form {
            Text(detail.data ?? "")
            TextField("Name", text: $name)
            if rename.error != nil { Text("Enter a unique, nonempty name.") }
            Button("Save") {
                Task {
                    do {
                        try await rename(Rename(id: detail.key, name: name))
                        dismiss()
                    } catch { return }
                }
            }.disabled(rename.isRunning)
        }
        .task { await detail.run() }
    }
}
