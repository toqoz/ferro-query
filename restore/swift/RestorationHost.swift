#if canImport(SwiftUI) && canImport(CryptoKit)
import SwiftUI

/// One managed restoration session per scene and owner. The owner is a stable
/// non-secret account identifier. The scene supplies the window ID.
@MainActor
public struct RestorationHost<Navigation: Codable & Equatable & Sendable, Content: View, Placeholder: View, Failure: View>: View {
    private let initial: Navigation
    private let owner: String
    private let disposition: Restoration<Navigation>.CloseDisposition
    private let content: (Restoration<Navigation>) -> Content
    private let placeholder: () -> Placeholder
    private let failure: (any Error, @escaping () -> Void) -> Failure
    private let explicitWindowID: UUID?
    @SceneStorage("dev.whit.restore.window") private var storedWindowID: String?
    @Environment(\.scenePhase) private var phase
    @State private var controller = HostController<Navigation>()
    @State private var attempt = 0

    public init(
        initial: Navigation, owner: String = "default", windowID: UUID? = nil,
        onOwnerChange: Restoration<Navigation>.CloseDisposition = .save,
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
        self.content = content
        self.placeholder = placeholder
        self.failure = failure
    }

    private struct Request: Equatable { let owner: String; let attempt: Int; let explicitID: UUID? }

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
        .task(id: Request(owner: owner, attempt: attempt, explicitID: explicitWindowID)) {
            guard !Task.isCancelled else { return }
            let window = explicitWindowID ?? storedWindowID.flatMap(UUID.init(uuidString:)) ?? UUID()
            if explicitWindowID == nil { storedWindowID = window.uuidString }
            let work = controller.transition(owner: owner, disposition: disposition) {
                let storage = try ManagedStorage.forOwner(owner)
                // Cleanup must not prevent opening an otherwise usable window.
                // Its explicit API is available for applications that need a report.
                var maintenanceError: (any Error)?
                do { try storage.prune() } catch { maintenanceError = error }
                let session = try await Restoration.open(at: storage.file(for: window), initial: initial, managed: true)
                session.maintenanceError = maintenanceError
                guard case .inUse = session.recovery, explicitWindowID == nil else { return session }
                await session.close()
                let replacement = UUID()
                let next = try await Restoration.open(at: storage.file(for: replacement), initial: initial, managed: true)
                next.maintenanceError = maintenanceError
                if next.recovery == nil { next.recovery = .windowIdentityReplaced }
                storedWindowID = replacement.uuidString
                return next
            }
            await work.value
        }
        .onChange(of: phase) {
            if phase != .active { Task { await controller.session?.flush() } }
        }
        .onDisappear { controller.stop() }
    }
}

extension Restoration {
    /// Explicitly delete the owner's managed checkpoints and quarantine files.
    /// Returns the IDs of windows that could not be removed because they are open.
    public static func removeSavedState(owner: String) throws -> [UUID] {
        try ManagedStorage.forOwner(owner).removeSavedState()
    }
}
#endif
