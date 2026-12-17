import CryptoKit
import SwiftUI
import UIKit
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
    var body: some View {
        host.overlay(alignment: .bottom) {
            if ProcessInfo.processInfo.environment["RESTORE_LAB_DIAGNOSTICS"] != nil { Diagnostics() }
        }
    }

    private var host: some View {
        let testFlush = ProcessInfo.processInfo.arguments.contains("-testBackgroundFlush")
        return RestorationHost(
            initial: Catalog(),
            owner: ProcessInfo.processInfo.environment["RESTORE_LAB_OWNER"] ?? "default",
            windowID: ProcessInfo.processInfo.environment["RESTORE_LAB_SCENE"].flatMap(UUID.init(uuidString:)),
            debounce: testFlush ? .seconds(300) : .seconds(1),
            maximumDelay: testFlush ? .seconds(300) : .seconds(5)
        ) { session in
            CatalogView(session: session)
                .environment(session)
                .onAppear { session.navigation.validate(against: Set(products)) }
                .safeAreaInset(edge: .top) {
                    if session.recovery != nil {
                        Text(session.status == .disabled
                            ? "Saving unavailable for this window"
                            : "The previous window could not be restored")
                            .font(.footnote)
                            .padding(8)
                    }
                }
        }
    }
}

/// Test-only state for UI test failure messages: the window ID the host keeps
/// in scene storage, this scene's session, the open sessions and the owner's files.
private struct Diagnostics: View {
    @SceneStorage("dev.whit.restore.window") private var window: String?
    @State private var text = ""

    var body: some View {
        // Refresh a few times after launch only, so the label never keeps the
        // main thread or accessibility snapshots busy.
        Text(text)
            .font(.system(size: 6))
            .accessibilityIdentifier("diagnostics")
            .accessibilityLabel(text)
            .allowsHitTesting(false)
            .task {
                for _ in 0..<10 {
                    text = summary
                    try? await Task.sleep(for: .seconds(2))
                }
            }
    }

    private var summary: String {
        let scenes = UIApplication.shared.connectedScenes.map { short($0.session.persistentIdentifier) }
        let open = UIApplication.shared.openSessions.map { short($0.persistentIdentifier) }
        let owner = ProcessInfo.processInfo.environment["RESTORE_LAB_OWNER"] ?? "default"
        let digest = SHA256.hash(data: Data(owner.utf8)).map { String(format: "%02x", $0) }.joined()
        let directory = URL.applicationSupportDirectory.appending(path: "WhitRestore/\(digest)")
        let files = ((try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? [])
            .sorted().map { short($0) + String($0.dropFirst(36)) }
        return "window=\(window.map(short) ?? "nil") scene=\(scenes) open=\(open.sorted()) files=\(files)"
    }

    private func short(_ value: String) -> String { String(value.prefix(8)) }
}

private struct CatalogView: View {
    @Bindable var session: Session
    @State private var departingPost: VisitID?
    @State private var pendingPost: VisitID?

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
                                let id = VisitID()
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
                    .visitScope(post, in: session)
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
    let visit: VisitID
    let discard: () -> Void
    @Environment(Session.self) private var session
    @RestorableState("body") private var text = ""
    @FocusState private var editing: Bool

    init(visit: VisitID, discard: @escaping () -> Void) {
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
                    session.navigation.post = VisitID()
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
                .visitScope(visit.id, in: session)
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
