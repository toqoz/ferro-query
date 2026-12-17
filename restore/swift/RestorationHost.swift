#if canImport(SwiftUI) && canImport(CryptoKit)
import SwiftUI
#if os(iOS)
import UIKit
#endif

/// One managed restoration session per scene and owner. The owner is a stable
/// non-secret account identifier. The scene supplies the window ID.
///
/// On iOS and iPadOS the checkpoint lives as long as the scene session: the
/// system keeps the session when it terminates a suspended app, and discards it
/// when the user closes the window in the app switcher. The host deletes the
/// checkpoints of discarded sessions the next time a window opens.
#if os(iOS)
@available(iOSApplicationExtension, unavailable)
#endif
@MainActor
public struct RestorationHost<Navigation: Codable & Equatable & Sendable, Content: View, Placeholder: View, Failure: View>: View {
    private let initial: Navigation
    private let owner: String
    private let disposition: Restoration<Navigation>.CloseDisposition
    private let content: (Restoration<Navigation>) -> Content
    private let placeholder: () -> Placeholder
    private let failure: (any Error, @escaping () -> Void) -> Failure
    private let explicitWindowID: UUID?
    private let debounce: Duration
    private let maximumDelay: Duration
    @SceneStorage("dev.whit.restore.window") private var storedWindowID: String?
    @Environment(\.scenePhase) private var phase
    @State private var controller = HostController<Navigation>()
    @State private var attempt = 0
    @State private var scene: String?

    public init(
        initial: Navigation, owner: String = "default", windowID: UUID? = nil,
        onOwnerChange: Restoration<Navigation>.CloseDisposition = .save,
        debounce: Duration = .seconds(1), maximumDelay: Duration = .seconds(5),
        @ViewBuilder placeholder: @escaping () -> Placeholder = { ProgressView() },
        @ViewBuilder failure: @escaping (any Error, @escaping () -> Void) -> Failure = { _, retry in
            ContentUnavailableView {
                Label("Could not open this window", systemImage: "exclamationmark.triangle")
            } description: {
                Text("Restoration could not start.")
            } actions: {
                Button("Retry", action: retry)
            }
        },
        @ViewBuilder content: @escaping (Restoration<Navigation>) -> Content
    ) {
        self.initial = initial
        self.owner = owner
        self.explicitWindowID = windowID
        self.disposition = onOwnerChange
        self.debounce = debounce
        self.maximumDelay = maximumDelay
        self.content = content
        self.placeholder = placeholder
        self.failure = failure
    }

    private struct Request: Equatable {
        let owner: String; let attempt: Int; let explicitID: UUID?; let scene: String?
    }

    public var body: some View {
        Group {
            if controller.owner == owner, let session = controller.session {
                content(session)
                    .id(ObjectIdentifier(session))
            } else if controller.owner == owner, let error = controller.error {
                failure(error) { attempt += 1 }
            } else {
                placeholder()
            }
        }
        #if os(iOS)
        .background { SceneSessionReader { if scene != $0 { scene = $0 } } }
        #endif
        .task(id: Request(owner: owner, attempt: attempt, explicitID: explicitWindowID,
                          scene: explicitWindowID == nil ? scene : nil)) {
            guard !Task.isCancelled else { return }
            // An explicit window ID is the app's to manage. Otherwise bind the
            // checkpoint to this scene's session before opening it.
            let scene = explicitWindowID == nil ? scene : nil
            #if os(iOS)
            guard explicitWindowID != nil || scene != nil else { return }
            #endif
            let window = explicitWindowID ?? storedWindowID.flatMap(UUID.init(uuidString:)) ?? UUID()
            if explicitWindowID == nil { storedWindowID = window.uuidString }
            let work = controller.transition(owner: owner, disposition: disposition) {
                let storage = try ManagedStorage.forOwner(owner)
                // Cleanup must not prevent opening an otherwise usable window.
                // Its explicit API is available for applications that need a report.
                #if os(iOS)
                let openScenes: (@MainActor @Sendable () -> Set<String>)? = {
                    Set(UIApplication.shared.openSessions.map(\.persistentIdentifier))
                }
                #else
                let openScenes: (@MainActor @Sendable () -> Set<String>)? = nil
                #endif
                let maintenanceError = await ManagedStorage.maintain(storage, openScenes: openScenes)
                let session = try await Self.open(window, in: storage, initial: initial, scene: scene,
                                                  debounce: debounce, maximumDelay: maximumDelay,
                                                  maintenanceError: maintenanceError)
                guard case .inUse = session.recovery, explicitWindowID == nil else { return session }
                await session.close()
                let replacement = UUID()
                let next = try await Self.open(replacement, in: storage, initial: initial, scene: scene,
                                               debounce: debounce, maximumDelay: maximumDelay,
                                               maintenanceError: maintenanceError)
                if next.recovery == nil { next.recovery = .windowIdentityReplaced }
                storedWindowID = replacement.uuidString
                return next
            }
            await work.value
        }
        .onChange(of: phase) {
            // Do not test the status here: descendants observe the same phase
            // change (a list saves its position as the scene deactivates), and
            // SwiftUI does not run their onChange before this one. flush()
            // runs after this update and skips a session with nothing pending.
            if phase != .active, let session = controller.session, session.lifecycle == .open {
                // Request the assertion synchronously as the scene deactivates,
                // before yielding to the asynchronous writer. Capture this
                // session so a later account switch cannot redirect the flush.
                #if os(iOS)
                let assertion = FlushAssertion()
                assertion.begin()
                Task {
                    defer { assertion.end() }
                    await Task.yield()
                    await session.flush()
                }
                #else
                Task {
                    await Task.yield()
                    await session.flush()
                }
                #endif
            }
        }
        .onDisappear { controller.stop() }
    }

    private static func open(_ window: UUID, in storage: ManagedStorage, initial: Navigation, scene: String?,
                             debounce: Duration, maximumDelay: Duration,
                             maintenanceError: (any Error)?) async throws -> Restoration<Navigation> {
        let file = storage.file(for: window)
        let session = try await Restoration.open(at: file, initial: initial, debounce: debounce,
                                                 maximumDelay: maximumDelay, managed: true)
        session.maintenanceError = maintenanceError
        // Bind only while holding the lease, so cleanup cannot race the binding.
        if let scene, session.ownsCheckpoint {
            do { try ManagedStorage.bind(file, toScene: scene) }
            catch { session.maintenanceError = session.maintenanceError ?? error }
        }
        return session
    }
}

#if os(iOS)
/// A best-effort assertion, not a guarantee of execution time. Expiration
/// releases it immediately even if an atomic checkpoint is still in progress.
@available(iOSApplicationExtension, unavailable)
@MainActor
private final class FlushAssertion {
    private var identifier = UIBackgroundTaskIdentifier.invalid
    private var ended = false

    func begin() {
        let id = UIApplication.shared.beginBackgroundTask(withName: "Whit Restore checkpoint") { [weak self] in
            self?.end()
        }
        if ended {
            if id != .invalid { UIApplication.shared.endBackgroundTask(id) }
        } else {
            identifier = id
        }
    }

    func end() {
        guard !ended else { return }
        ended = true
        if identifier != .invalid { UIApplication.shared.endBackgroundTask(identifier) }
        identifier = .invalid
    }
}

/// Reports the persistent identifier of the scene session that displays the host.
private struct SceneSessionReader: UIViewRepresentable {
    let found: @MainActor (String) -> Void

    func makeUIView(context: Context) -> Probe {
        let probe = Probe()
        probe.isUserInteractionEnabled = false
        probe.found = found
        return probe
    }

    func updateUIView(_ probe: Probe, context: Context) {
        probe.found = found
        probe.report()
    }

    final class Probe: UIView {
        var found: (@MainActor (String) -> Void)?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            report()
        }

        func report() {
            guard let id = window?.windowScene?.session.persistentIdentifier, let found else { return }
            // Never modify SwiftUI state during a view update.
            Task { @MainActor [found] in found(id) }
        }
    }
}
#endif

extension Restoration {
    /// Explicitly delete the owner's managed checkpoints and quarantine files.
    /// Returns the IDs of windows that could not be removed because they are open.
    public static func removeSavedState(owner: String) throws -> [UUID] {
        try ManagedStorage.forOwner(owner).removeSavedState()
    }
}
#endif
