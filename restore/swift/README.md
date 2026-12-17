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
    var id = VisitID()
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
                    Editor().visitScope(visit.id, in: session)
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

Place one host at the outermost root of each window (outside tabs, navigation
destinations and conditional content). Keep it mounted for the lifetime of the
window: removing it closes the session, and showing it again opens a new session.
It waits for the checkpoint before presenting content and flushes on scene
deactivation. On iOS the host is for applications, not app extensions. On iOS
and iPadOS a window's checkpoint lives as long as its scene session, like
Android saved instance state (see [Window lifetime](#window-lifetime)).

```swift
WindowGroup {
    RestorationHost(initial: Routes()) { session in
        Catalog(session: session)
    }
}
```

Pass a stable account identifier as `owner:` when the app has accounts.
Provide `placeholder:` and `failure:` (error and retry action) for custom
loading and startup-failure views. The [iOS example](../../examples/restore/ios)
also shows duplicate pushes, sheets, a custom panel, a split view and tabs.

## Lifetime

- The binding is the app's navigation state. When it changes, the session
  encodes that small value on the main actor. Each `VisitID` encountered
  during encoding registers itself. Use normal Codable synthesis or encode
  your IDs directly into the supplied encoder. Keep IDs stable during view
  updates. Include all navigation changes in equality.
- Prefer rendering IDs already in navigation. Swift shares an unregistered
  scope while a view or caller holds it, promoting that same scope (including
  edits) if the ID is registered. Until then the fields are in memory only;
  the first write emits a warning in debug builds. The
  [Compose holder](../kotlin) similarly promotes pending providers after a
  committed navigation change, logging once when the pending provider enters.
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
  that no longer decode use the declared initial value. Debug builds warn once
  per key/type when a key is used with incompatible types or its stored value
  cannot decode. Multiple views may deliberately read/write the same key and
  type; that is shared state, not a duplicate-key error.
- Validate destinations against authoritative data when it arrives. A
  pending query or a single page cannot establish that an item was deleted.
  [Catalog.swift](../../examples/restore/ios/Sources/RestoreLab/Catalog.swift)
  shows how to remove a missing parent and its descendants.

## Custom navigation encoding

The visit collector runs during the navigation's encoding. A custom
`encode(to:)` must pass visit IDs through the supplied encoder, not encode them
into an opaque string or byte blob with another encoder.

```swift
struct Route: Codable, Equatable, Sendable {
    var visit: VisitID

    init(visit: VisitID) { self.visit = visit }

    init(from decoder: Decoder) throws {
        visit = try decoder.singleValueContainer().decode(VisitID.self)
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(visit) // Registers the visit.
        // Do not encode visit with a separate JSONEncoder and store its bytes.
    }
}
```

Also avoid custom equality that ignores visit identities or other navigation
changes; an equal assignment does not trigger a checkpoint. Standard
`Codable` and `Equatable` synthesis is usually sufficient.

## Reusing a composer

Store an optional `VisitID` in the navigation model for an unfinished
post. Create the ID when the user starts a post. Restore that same ID when
reopening the task. A fixed route name or a missing server ID cannot identify
which draft belongs to a particular visit.

```swift
// Start a new post, or replace a sent post without closing the view.
session.navigation.post = VisitID()

// In the view, keep all temporary form state inside this boundary.
if let id = session.navigation.post {
    PostForm().visitScope(id, in: session)
}
```

Set `post` to `nil` on discard. After a successful send, close the visit or
assign a fresh ID. Check that the completion still belongs to the active ID
before making that change. Keep the same ID on failure so the user can retry.
See [the sample](../../examples/restore/ios/Sources/RestoreLab/RestoreLab.swift).

## Window lifetime

The managed host follows the system's scene session, so a window can come back
when the system ended it and starts over when the user did.

| What happened | Scene session | Next launch |
| --- | --- | --- |
| The system terminated the suspended app, for example under memory pressure (stopping it from Xcode behaves the same) | Kept | Restores the window if the system had saved its scene storage |
| The user swiped the app or window away in the app switcher | Discarded | Starts with `initial`; the host deletes the old checkpoint |
| On macOS, the user closed the window | Discarded | Starts with `initial`; the old checkpoint expires after 90 days |

iOS gives a suspended app no callback when the user closes it, so the host
does not try to detect the gesture. It keeps the window ID in scene storage
and records the scene session's persistent identifier next to the checkpoint.
The system decides when scene storage is saved and does not guarantee it,
usually doing so when the scene moves to the background. A window ended
before that starts over, so treat restoration as best effort.
When a window opens, the host deletes that owner's checkpoints whose session
is no longer in `UIApplication.openSessions`, together with their lock files.
A checkpoint can therefore outlive its window until the app next opens a
window, but it is never restored. Closed windows leave no files behind, so the
work on each open depends on the windows that can still be restored, not on
how many the user has closed. iPadOS can keep
a recently closed window's session so the user can reopen it from the app
switcher; its checkpoint stays until the system discards that session.

Checkpoints written before this binding existed and those for an explicit
`windowID:` are not bound to a scene; they expire 90 days after the last open.
Files opened with `Restoration.open(at:)` are neither bound nor expired; the
app decides their lifetime. Restoration
fields go away with the window, so keep anything the user expects to survive
closing the app, such as a draft they would miss, in the app's own storage.

## Storage

The host manages per-owner/per-window files in a dedicated Application Support
directory excluded from backups. Owner identifiers are SHA-256 hashed, not used
as raw filenames. Each scene retains a UUID in scene storage, and on iOS a
`.scene` file beside the checkpoint names the owning scene session. A
collision on an automatically assigned window ID opens a new UUID and reports
`.windowIdentityReplaced`. An explicit `windowID:` never switches silently.
On owner change, the host waits for the previous session to close before opening
the next one; the default keeps the last checkpoint for a later sign-in. Set
`onOwnerChange: .discard` to delete the previous window's checkpoint.

Managed checkpoints are eligible for cleanup 90 days after the last open, not
the last edit. A checkpoint bound to a discarded scene session is removed the
next time a window of the same owner opens. The host checks both on open,
off the main actor, skipping live locks and expiry of unrecognized formats;
inspect `maintenanceError` for cleanup errors.
`try Restoration<Routes>.removeSavedState(owner: accountID)` explicitly deletes
that owner's managed checkpoints and quarantine files, returning IDs skipped
because another session holds them. Close live sessions first. Every cleanup
deletes a window's files only while holding its lock, deciding from what it
reads after taking the lock, and removes the lock file last; an acquirer checks
that the lock it obtained is still the file at that path. Locks left by
earlier versions are removed on the next open.

For custom storage, use `try await Restoration.open(at: file, initial: Routes())`.
Give each account and window a separate file. Explicit files are not subject
to managed expiry. A process-local lease and an exclusive nonblocking file lock
on a separate, stable `.lock` sibling protect the checkpoint through atomic
replacement. All participants must use the same locking convention.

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
| `.inUse` | Another session holds the file. | Disabled |
| `.windowIdentityReplaced` | The managed host opened a fresh window after an identity collision. | Enabled |

When `status == .disabled`, navigation and editing work in memory. No write,
including `flush()`, can overwrite the file in that session. Open a new session
once access returns or a compatible version is available. Plan schema changes
in your Codable types or choose a new file. Remove quarantined files according
to the app's retention and sign-out policy. Cancellation and errors encoding
the initial navigation still throw.

### Saving changes

Navigation changes request an immediate checkpoint. Field edits coalesce for
one second by default, with a five-second maximum wait from the first edit
not yet submitted to the writer. Configure `debounce:` and `maximumDelay:`
on the host or when opening an explicit file. The session keeps at most one
write in flight; edits arriving during a write form the next batch. These timings bound the
requested save time while the app is running, not the completion time of I/O.

The writer reuses encoded bytes for unchanged field edits and skips replacing
the file if the encoded navigation and fields match the last successful
checkpoint. Navigation and fields still share one atomically replaced file;
no format migration is needed. Custom encoders should be deterministic.
The first write after opening an older checkpoint may normalize JSON key order.

The host flushes when the scene becomes inactive or enters the background.
On iOS it requests additional background time before the flush and releases it
on completion or expiration. The flush starts after the views have handled
the same scene-phase change, so state that a descendant writes as the scene
deactivates (such as a list position) is included. An explicit-file session
should call `await session.flush()` on deactivation (after yielding once, for
the same reason) and, on iOS, obtain and release its own
`UIApplication.beginBackgroundTask` assertion when appropriate.
Concurrent flushes join a write that covers their outstanding revision. If
that write fails with an I/O error, they share one immediate retry using the
latest snapshot, including when they joined an already running write.

Write I/O failures preserve the last good checkpoint and automatically retry
with the latest snapshot after 1, 2 and 4 seconds. A flush's immediate
retry does not consume this automatic retry budget. After those attempts,
a new change or explicit flush can try again. Encoding errors wait for a
change or a manual retry; saving-disabled sessions never retry. While retrying,
inspect `status` and `lastError`. The timer is canceled when the session closes.
Abrupt termination, suspension, slow I/O or a save failure can lose uncommitted
edits; even the five-second deadline is not a durability guarantee.

### Closing a session

| Lifecycle | Persistence |
| --- | --- |
| `.open` | Accepts navigation and field changes, debounce and flush. |
| `.closing` | Stops accepting writes, cancels debounce and either commits a final snapshot or removes the checkpoint. Existing views may still read and edit detached fields in memory. |
| `.closed` | No queued write can recreate a discarded checkpoint or overwrite the next owner's data. The lock has been released. |

Call `await session.close(.save)` to commit the final snapshot, or
`await session.close(.discard)` to remove the current checkpoint. Quarantined
files remain until explicit owner deletion or managed expiry. The first close
wins; concurrent callers await it. A saving-disabled session never deletes or
overwrites the file, even on discard. Closing reports failures in `lastError`
and `status`. After close, inspect `lifecycle` rather than treating a successful
last save as permission to make new writes.

Run `swift test` from the repository root. On Linux toolchains that require
LLD for Observation, use `swift test -Xswiftc -use-ld=lld`.
