import Foundation
import SwiftUI

@main @MainActor
struct CatalogApp: App {
    private let screen = DirectoryScreen(session: CatalogSession.demo())

    var body: some Scene {
        WindowGroup { screen }
    }
}

@MainActor
private struct DirectoryScreen: View {
    @State private var model: DirectoryModel
    @State private var prepend: PrependAction
    @State private var text = ""
    @State private var selected: ProductRow?
    private let session: CatalogSession
    private let manual: ManualDirectory?
    private let details: DetailQueries

    init(session: CatalogSession) {
        self.session = session
        details = DetailQueries(session.details())
        let direct = ProcessInfo.processInfo.arguments.contains("-manual") ? ManualDirectory(session) : nil
        manual = direct
        _model = State(initialValue: direct?.observed() ?? DirectoryQueries(session.directory()).observed("", anchor: 100500))
        _prepend = State(initialValue: PrependAction(session.prepend()))
    }

    var body: some View {
        NavigationStack {
            InfiniteQueryList(model, id: \.id) { row in
                Button {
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
            .toolbar {
                Button("Sync +10") { Task { try await prepend(10); manual?.refresh() } }
                    .disabled(prepend.isRunning)
            }
            .sheet(isPresented: Binding(get: { selected != nil }, set: { if !$0 { selected = nil } }), onDismiss: { manual?.refresh() }) {
                if let row = selected { Editor(row: row, details: details, command: session.rename()) }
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
