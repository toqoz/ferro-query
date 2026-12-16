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
- A hidden tab keeps its visits as long as its IDs are still in the model.
  Removing the last reference to an ID detaches its fields. Late setters
  from an outgoing view cannot recreate that entry. To transfer a visit
  between two containers, assign the new navigation in one mutation.
- The scope modifier supplies storage to the view and its descendants.
  Choose one stable key per field. Use small `Codable & Sendable` value
  types and replace the value when it changes. Missing fields or fields
  that no longer decode use the declared initial value.
- Validate destinations against authoritative data when it arrives. A
  pending query or a single page cannot establish that an item was deleted.
  [Catalog.swift](../../examples/restore/ios/Sources/RestoreLab/Catalog.swift)
  shows how to remove a missing parent and its descendants.

## Storage

Give each account and window a separate file and one live session per file.
A missing file starts fresh. Opening a corrupt or incompatible checkpoint
throws and leaves the original intact. Plan schema changes in your Codable
types or choose a new file. These checkpoints are unencrypted. Exclude
sensitive values and use application storage for durable documents.

Navigation changes request an immediate checkpoint. Field edits coalesce for
150 ms by default. A writer actor encodes fields and atomically replaces the
file containing both navigation and fields. Request `await session.flush()`
when the scene becomes inactive. Check `status` and `lastError` and retry
failed saves with `flush()`. Abrupt termination can lose uncommitted edits.

Run `swift test` from the repository root. On Linux toolchains that require
LLD for Observation, use `swift test -Xswiftc -use-ld=lld`.
