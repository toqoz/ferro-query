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

The app edits temporary screen state. It never writes a product record.
To check gesture handling manually, cancel an edge swipe halfway through,
then complete it. Only the completed pop should discard the top entry.

## What the app supplies

- [Catalog.swift](Sources/RestoreLab/Catalog.swift) describes the app's own
  navigation values. Each new presentation gets a UUID. The product ID locates
  data, and the UUID distinguishes two visits to the same product.
- Every `RestorationID` encoded in the navigation value keeps its fields,
  even when the corresponding tab is hidden. A data source must distinguish a
  pending load from an authoritative deletion.
- [RestoreLab.swift](Sources/RestoreLab/RestoreLab.swift) passes a visit's
  fields to its form through the environment. The form opts in via
  `@RestorableState("name")`. Its ordinary `@State` stays transient.

[Restoration.swift](../../../restore/swift/Restoration.swift) saves one versioned
checkpoint containing navigation and fields. Removing a visit detaches its
fields even while SwiftUI is animating the old view. An actor serializes
atomic file replacement and rejects older revisions. Text edits are coalesced
for 150 ms. The app requests a flush when the scene becomes inactive. Abrupt
termination can lose edits that have not reached disk.

This is a single-window, single-account fixture with a small local catalog.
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

The Swift 6 host checks use real files on Linux or macOS. The two Xcode
commands require the corresponding simulator runtimes. Each UI scenario gets
a unique file name and relaunches the app against that same file. These tests
exercise cold launches after a completed write. They do not simulate an OS
memory-pressure termination or rely on system restoration of a scene.
