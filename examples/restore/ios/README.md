# Restore Lab

A SwiftUI sample using [Whit Restore](../../../restore/swift) on iOS 17+. The app owns its navigation. It uses a
`NavigationStack`, a sheet, a custom overlay, and a `NavigationSplitView` in a
second tab. There is no router package or Rust dependency.

## Try it

With Xcode and XcodeGen installed, run these commands in this directory.

```sh
xcodegen generate
open RestoreLab.xcodeproj
```

Run **RestoreLab** on an iPhone or iPad simulator. Use sample text only. The
demo stores the selected fields as plain JSON in Application Support.

1. Open **Product 42** in **Catalog**. Type "First" and toggle **Preview**.
2. Tap **Open again**, type "Second", then **Edit in sheet** and type "Third".
3. Wait for **On disk**. Stop and run the app again. The sheet should show
   "Third". Close it to see "Second". Go back to see "First". Preview resets.
4. Reopen the same product. A new visit should start empty. Try the same
   sequence with **Edit in panel**, which uses a custom SwiftUI transition.
5. Switch to **Browse**, select the same product and enter another name.
   Relaunch here, then switch tabs. Each visit should retain its own text.
6. Return to the root of **Catalog** and tap **New post**. Type some text,
   wait for **On disk** and relaunch. The unfinished post should reopen.
   **Send & new** simulates success and replaces the visit in place. The
   next post should be empty. Type again, tap **Discard** and reopen
   **New post** to check that the discarded text is gone.

7. Type in an editor and wait for **On disk**. Go to the Home Screen, then
   stop the app from Xcode. Run it again: the window should restore, as it
   would after the system terminated the app. Now swipe the app away in the
   app switcher and launch it from the Home Screen: it should start at the
   catalog root.

The app edits temporary screen state. It never writes a product record or
sends a post.
To check gesture handling manually, cancel an edge swipe halfway through,
then complete it. Only the completed pop should discard the top entry.

## What the app supplies

- [Catalog.swift](Sources/RestoreLab/Catalog.swift) describes the app's own
  navigation values. Each new presentation gets a UUID. The product ID locates
  data, and the UUID distinguishes two visits to the same product.
- Every `VisitID` encoded in the navigation value keeps its fields,
  even when the corresponding tab is hidden. A data source must distinguish a
  pending load from an authoritative deletion.
- The new-post form has no document ID. Its optional `post` visit ID in
  `Catalog` survives relaunch. A fresh ID resets the same editor for a new
  post. A real app should replace the ID only on success and check that the
  completion still belongs to the current visit.
- [RestoreLab.swift](Sources/RestoreLab/RestoreLab.swift) passes a visit's
  fields to its form through the environment. The form opts in via
  `@RestorableState("name")`. Its ordinary `@State` stays transient.

[Restoration.swift](../../../restore/swift/Restoration.swift) saves one versioned
checkpoint containing navigation and fields. Removing a visit detaches its
fields from storage immediately. The departing view retains its original
scope through its exit animation. An actor serializes
atomic file replacement and rejects older revisions. Text edits are coalesced
for one second, with a five-second save deadline during continuous edits.
Unchanged checkpoints do not replace the file. The host flushes on scene
deactivation, requesting additional iOS background execution time if needed.
Abrupt termination can lose edits that have not reached disk.

If recovery is necessary, a banner indicates that the previous window could
not be restored or that saving is unavailable. A session with saving disabled
still lets you use the catalog. A failure to start a session offers **Retry**.

This is a single-account fixture with a small local catalog.
The app waits for its checkpoint before displaying any editable content.
The sample does not cover account changes, external links, schema
migration, sensitive fields or live server conflicts. Only presentations
represented in the app's navigation values can be recreated.

## Checks

```sh
swift test --package-path ../../..
bash test-ios.sh iphone
bash test-ios.sh ipad
```

`test-ios.sh iphone 1` and `test-ios.sh iphone 2` run the two halves of the UI
tests that pull request CI runs in parallel. The script lists the tests in
shard 1; shard 2 runs every other test.

The Swift 6 host checks use real files on Linux or macOS. The two Xcode
commands require the corresponding simulator runtimes. Each UI scenario gets
a unique file name and relaunches the app against that same file. Most tests
exercise cold launches after a completed write with an explicit window ID.
The background-flush test uses a five-minute debounce deadline and leaves the
scene before waiting for the checkpoint, verifying save on deactivation.
One test leaves the window ID to the scene session, sends the app to the Home
Screen and terminates it, which is how the system ends a suspended app. UI
tests cannot close a scene in the app switcher; `swift test` covers deleting
the checkpoints of discarded sessions.
The post test uses `-holdDismissal` to pause the departing editor after a
navigation change and check its text following a redraw.
