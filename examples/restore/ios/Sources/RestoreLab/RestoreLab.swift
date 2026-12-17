import SwiftUI
import WhitRestore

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
    @State private var attempt = 0

    var body: some View {
        Group {
            if let session {
                CatalogView(session: session)
                    .environment(session)
                    .safeAreaInset(edge: .top) {
                        if session.recovery != nil {
                            Text(session.status == .disabled
                                ? "Saving unavailable for this window"
                                : "The previous window could not be restored")
                                .font(.footnote)
                                .padding(8)
                        }
                    }
            } else if failed {
                ContentUnavailableView {
                    Label("Could not open this window", systemImage: "exclamationmark.triangle")
                } description: {
                    Text("The catalog could not start a restoration session.")
                } actions: {
                    Button("Retry") {
                        failed = false
                        attempt += 1
                    }
                }
            } else {
                ProgressView()
            }
        }
        .task(id: attempt) {
            guard session == nil else { return }
            // This demo has one window. UI tests use a fresh slot per scenario.
            let slot = ProcessInfo.processInfo.environment["RESTORE_LAB_SCENE"]
                .flatMap(UUID.init(uuidString:))?.uuidString ?? "catalog"
            let file = URL.applicationSupportDirectory.appending(path: "\(slot).json")
            do {
                let restored = try await Session.open(at: file, initial: Catalog())
                restored.navigation.validate(against: Set(products))
                session = restored
            } catch is CancellationError {
                return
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
    @State private var departingPost: RestorationID?
    @State private var pendingPost: RestorationID?

    var body: some View {
        let post = session.navigation.post ?? pendingPost ?? departingPost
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
                    .toolbar {
                        ToolbarItem(placement: .primaryAction) {
                            Button("New post") {
                                let id = RestorationID()
                                if ProcessInfo.processInfo.arguments.contains("-deferPostRegistration") {
                                    // UI test: present the editor before a delayed registration.
                                    pendingPost = id
                                } else {
                                    session.navigation.post = id
                                }
                            }
                            .accessibilityIdentifier("newPost")
                        }
                    }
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
            .disabled(session.navigation.panel != nil || post != nil)
            .accessibilityHidden(session.navigation.panel != nil || session.navigation.sheet != nil || post != nil)

            if let panel = session.navigation.panel {
                Color.black.opacity(0.28).ignoresSafeArea()
                Editor(visit: panel, surface: .panel)
                    .frame(maxWidth: 440)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 24))
                    .padding()
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
            if let post {
                Color.black.opacity(0.28).ignoresSafeArea()
                VStack {
                    PostForm(visit: post) {
                        if pendingPost == post {
                            pendingPost = nil
                            return
                        }
                        guard session.navigation.post == post else { return }
                        // UI tests pause the outgoing view after the visit has
                        // left navigation, forcing a redraw without timing a frame.
                        if ProcessInfo.processInfo.arguments.contains("-holdDismissal") {
                            departingPost = post
                        }
                        withAnimation { session.navigation.post = nil }
                    }
                    .restorationScope(post, in: session)
                    .disabled(departingPost != nil)
                    if pendingPost == post {
                        Button("Register post") {
                            session.navigation.post = post
                            pendingPost = nil
                        }
                        .accessibilityIdentifier("registerPost")
                    }
                    if departingPost != nil {
                        Button("Finish dismissal") { departingPost = nil }
                            .accessibilityIdentifier("finishDismissal")
                    }
                }
                .padding()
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

private struct PostForm: View {
    let visit: RestorationID
    let discard: () -> Void
    @Environment(Session.self) private var session
    @RestorableState("body") private var text = ""
    @FocusState private var editing: Bool

    init(visit: RestorationID, discard: @escaping () -> Void) {
        self.visit = visit
        self.discard = discard
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Text("New post").font(.headline)
                Spacer()
                if session.navigation.post == visit {
                    SaveIndicator()
                } else {
                    Text("In memory only").font(.caption)
                }
            }
            HStack {
                TextField("Post text", text: $text)
                    .textFieldStyle(.roundedBorder)
                    .accessibilityIdentifier("postText")
                    .focused($editing)
                if editing { Button("Done") { editing = false } }
            }
            HStack {
                Button("Discard", role: .destructive, action: discard)
                    .accessibilityIdentifier("discardPost")
                Spacer()
                Button("Send & new") {
                    // Simulated success. A real app waits for the send to
                    // succeed and checks that this is still the active visit.
                    guard session.navigation.post == visit else { return }
                    session.navigation.post = RestorationID()
                }
                .accessibilityIdentifier("sendAndNew")
                .disabled(text.isEmpty || session.navigation.post != visit)
            }
            .buttonStyle(.bordered)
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
                .restorationScope(visit.id, in: session)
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
            case .disabled: Text("In memory only")
            }
        }.font(.caption)
    }
}

private struct NameForm: View {
    @RestorableState("name") private var name = ""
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
