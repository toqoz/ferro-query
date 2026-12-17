# Whit Restore for Swift

Add the **WhitRestore** product from this repository's Swift package. The
SwiftUI API requires iOS 17 or macOS 14. The product has no Rust, database or
Whit Query dependency.

## A screen with two kinds of state

Use a small `Codable & Equatable & Sendable` value for the window's navigation.
Give each **visit** a fresh identity. Two visits to the same product can then
have independent edits.

```swift
import SwiftUI
import WhitRestore

struct Visit: Identifiable, Hashable, Codable, Sendable {
    var id = RestorationID()
    let product: Int
}

struct Routes: Codable, Equatable, Sendable {
    var path: [Visit] = []
}

struct Catalog: View {
    @Bindable var session: Restoration<Routes>

    var body: some View {
        NavigationStack(path: $session.navigation.path) {
            Button("Open") { session.navigation.path.append(Visit(product: 42)) }
                .navigationDestination(for: Visit.self) { visit in
                    Editor().restorationScope(visit.id, in: session)
                }
        }
    }
}

struct Editor: View {
    @RestorableState("name") private var name = ""
    @State private var preview = false

    var body: some View {
        Form {
            TextField("Name", text: $name)
            Toggle("Preview", isOn: $preview)
        }
    }
}
```

Open the session with `try await Restoration.open(at: file, initial: Routes())`
before presenting the editable UI. The [iOS example](../../examples/restore/ios)
shows the launch task, scene deactivation, duplicate pushes, sheets, a custom
panel, a split view and independent tabs.

## Lifetime

- The binding is the app's navigation state. When it changes, the session
  encodes that small value on the main actor. Each `RestorationID` encountered
  during encoding registers itself. Use normal Codable synthesis or encode
  your IDs directly into the supplied encoder. Keep IDs stable during view
  updates. Include all navigation changes in equality.
- Prefer rendering IDs already in navigation. Swift shares an unregistered
  scope while a view or caller holds it, promoting that same scope (including
  edits) if the ID is registered. Until then the fields are in memory only;
  the first write emits a warning in debug builds. Unlike Swift, the
  [Compose holder](../kotlin) requires registration before entering a visit.
- A hidden tab keeps its visits as long as its IDs are still in the model.
  Removing the last reference to an ID detaches its fields. Late setters
  from an outgoing view cannot recreate that entry. A departing form keeps
  its original values for the rest of the animation. A later registration
  of the same ID cannot recover that detached scope; use a fresh ID for each
  new presentation. To transfer an existing visit between two containers,
  assign the new navigation in one mutation.
- The scope modifier supplies storage to the view and its descendants.
  Choose one stable key per field. Use small `Codable & Sendable` value
  types and replace the value when it changes. Missing fields or fields
  that no longer decode use the declared initial value.
- Validate destinations against authoritative data when it arrives. A
  pending query or a single page cannot establish that an item was deleted.
  [Catalog.swift](../../examples/restore/ios/Sources/RestoreLab/Catalog.swift)
  shows how to remove a missing parent and its descendants.

## Reusing a composer

Store an optional `RestorationID` in the navigation model for an unfinished
post. Create the ID when the user starts a post. Restore that same ID when
reopening the task. A fixed route name or a missing server ID cannot identify
which draft belongs to a particular visit.

```swift
// Start a new post, or replace a sent post without closing the view.
session.navigation.post = RestorationID()

// In the view, keep all temporary form state inside this boundary.
if let id = session.navigation.post {
    PostForm().restorationScope(id, in: session)
}
```

Set `post` to `nil` on discard. After a successful send, close the visit or
assign a fresh ID. Check that the completion still belongs to the active ID
before making that change. Keep the same ID on failure so the user can retry.
See [the sample](../../examples/restore/ios/Sources/RestoreLab/RestoreLab.swift).

## Storage

Give each account and window a separate file and one live session per file.
These checkpoints and their backups are unencrypted. Exclude sensitive
values and use application storage for durable documents.

### Opening a window

A missing file starts fresh. If the checkpoint cannot be restored, the
session starts with the supplied initial navigation. Inspect `session.recovery`
for the startup diagnostic. It stays available after subsequent saves.

| Recovery | What happens to the original | Saving |
| --- | --- | --- |
| `.quarantined(file:cause:)` | A decoding error in the current format or navigation moves the bytes to a unique sibling file. | Enabled |
| `.unsupportedVersion` | The file stays in place, even if its other keys have changed. | Disabled |
| `.unavailable` | A read, move or other restoration error prevents safe replacement. | Disabled |

When `status == .disabled`, navigation and editing work in memory. No write,
including `flush()`, can overwrite the file in that session. Open a new session
once access returns or a compatible version is available. Plan schema changes
in your Codable types or choose a new file. Remove quarantined files according
to the app's retention and sign-out policy. Cancellation and errors encoding
the initial navigation still throw.

### Saving changes

Navigation changes request an immediate checkpoint. Field edits coalesce for
150 ms by default. A writer actor encodes fields and atomically replaces the
file containing both navigation and fields. Request `await session.flush()`
when the scene becomes inactive. Check `status` and `lastError` and retry
failed saves with `flush()`. Abrupt termination can lose uncommitted edits.

Run `swift test` from the repository root. On Linux toolchains that require
LLD for Observation, use `swift test -Xswiftc -use-ld=lld`.
