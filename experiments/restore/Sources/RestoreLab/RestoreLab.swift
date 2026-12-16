import SwiftUI

typealias Session = Restoration<Catalog>

@main
struct RestoreLab: App {
    var body: some Scene {
        WindowGroup { Launch() }
    }
}

private let products = [42, 43, 44, 45]

private struct Launch: View {
    @Environment(\.scenePhase) private var phase
    @State private var session: Session?
    @State private var failed = false

    var body: some View {
        Group {
            if let session {
                CatalogView(session: session)
                    .environment(session)
            } else if failed {
                ContentUnavailableView("Could not read the saved window", systemImage: "exclamationmark.triangle")
            } else {
                ProgressView()
            }
        }
        .task {
            guard session == nil else { return }
            // This demo has one window. UI tests use a fresh slot per scenario.
            let slot = ProcessInfo.processInfo.environment["RESTORE_LAB_SCENE"]
                .flatMap(UUID.init(uuidString:))?.uuidString ?? "catalog"
            let file = URL.applicationSupportDirectory.appending(path: "\(slot).json")
            let archive = Archive<Catalog>(file: file)
            do {
                let value = try await archive.load()
                guard !Task.isCancelled else { return }
                let restored = Session(archive: archive, restoring: value)
                restored.navigation.validate(against: Set(products))
                session = restored
            } catch {
                failed = true
            }
        }
        .onChange(of: phase) {
            if phase != .active { Task { await session?.flush() } }
        }
    }
}

private struct CatalogView: View {
    @Bindable var session: Session

    var body: some View {
        ZStack {
            TabView(selection: $session.navigation.tab) {
                NavigationStack(path: $session.navigation.path) {
                    List(products, id: \.self) { id in
                        Button {
                            session.navigation.path.append(Visit(id))
                        } label: {
                            Label("Product \(id)", systemImage: "shippingbox")
                        }
                        .accessibilityIdentifier("open\(id)")
                    }
                    .navigationTitle("Catalog")
                    .navigationDestination(for: Visit.self) { visit in
                        Editor(visit: visit, surface: .stack)
                    }
                }
                .tabItem { Label("Catalog", systemImage: "list.bullet") }
                .tag(Catalog.Tab.catalog)

                Browser(session: session)
                    .tabItem { Label("Browse", systemImage: "sidebar.left") }
                    .tag(Catalog.Tab.browse)
            }
            .disabled(session.navigation.panel != nil)
            .accessibilityHidden(session.navigation.panel != nil || session.navigation.sheet != nil)

            if let panel = session.navigation.panel {
                Color.black.opacity(0.28).ignoresSafeArea()
                Editor(visit: panel, surface: .panel)
                    .frame(maxWidth: 440)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 24))
                    .padding()
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .sheet(item: $session.navigation.sheet) { visit in
            Editor(visit: visit, surface: .sheet)
                .presentationDetents([.medium, .large])
        }
    }
}

private struct Browser: View {
    @Bindable var session: Session
    @Environment(\.horizontalSizeClass) private var width
    @State private var column: NavigationSplitViewColumn

    init(session: Session) {
        self.session = session
        _column = State(initialValue: session.navigation.selection == nil ? .sidebar : .detail)
    }

    var body: some View {
        NavigationSplitView(preferredCompactColumn: $column) {
            List(products, id: \.self) { id in
                Button {
                    session.navigation.select(id)
                    column = .detail
                } label: {
                    Label("Product \(id)", systemImage: "shippingbox")
                }
                .accessibilityIdentifier("select\(id)")
            }
            .navigationTitle("Browse")
        } detail: {
            if let visit = session.navigation.selection {
                Editor(visit: visit, surface: .split)
                    .navigationTitle("Details")
            } else {
                ContentUnavailableView("Select a product", systemImage: "shippingbox")
            }
        }
        .navigationSplitViewStyle(.balanced)
        .onChange(of: column) {
            if width == .compact && column == .sidebar && session.navigation.tab == .browse {
                session.navigation.select(nil)
            }
        }
    }
}

private struct Editor: View {
    enum Surface { case stack, sheet, panel, split }
    let visit: Visit
    let surface: Surface
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                Text("Product \(visit.product)").font(.title2.bold())
                Spacer()
                SaveIndicator()
            }
            NameForm()
                .environment(session.fields(for: visit.id))
                .id(visit.id)
            switch surface {
            case .stack:
                Button("Open again") { session.navigation.path.append(Visit(visit.product)) }
                    .accessibilityIdentifier("again")
                Button("Edit in sheet") { session.navigation.sheet = Visit(visit.product) }
                    .accessibilityIdentifier("sheet")
                Button("Edit in panel") {
                    withAnimation { session.navigation.panel = Visit(visit.product) }
                }
                .accessibilityIdentifier("panel")
            case .sheet:
                Button("Close sheet") { dismiss() }
                    .accessibilityIdentifier("dismissSheet")
            case .panel:
                Button("Close panel") {
                    withAnimation { session.navigation.panel = nil }
                }
                .accessibilityIdentifier("dismissPanel")
            case .split:
                EmptyView()
            }
        }
        .buttonStyle(.bordered)
        .padding(24)
        .frame(maxWidth: 540)
        .navigationBarTitleDisplayMode(.inline)
    }
}

private struct SaveIndicator: View {
    @Environment(Session.self) private var session

    var body: some View {
        Group {
            switch session.status {
            case .pending: Text("Saving…")
            case .saved: Text("On disk").accessibilityIdentifier("saved")
            case .failed: Button("Retry") { Task { await session.flush() } }
            }
        }.font(.caption)
    }
}

private struct NameForm: View {
    @RestorableText("name") private var name
    @State private var preview = false
    @FocusState private var editing: Bool

    var body: some View {
        HStack {
            TextField("Product name", text: $name)
                .textFieldStyle(.roundedBorder)
                .accessibilityIdentifier("name")
                .focused($editing)
            if editing {
                Button("Done") { editing = false }
            }
        }
        Toggle("Preview", isOn: $preview)
        if preview { Text(name).font(.headline) }
    }
}

@propertyWrapper @MainActor
private struct RestorableText: DynamicProperty {
    @Environment(Fields.self) private var fields
    private let key: String
    init(_ key: String) { self.key = key }

    var wrappedValue: String {
        get { fields[key] }
        nonmutating set { fields[key] = newValue }
    }

    var projectedValue: Binding<String> {
        Binding(get: { wrappedValue }, set: { wrappedValue = $0 })
    }
}
