# Whit Restore for Compose

Scope a saveable navigation tree to a session. Keep the app's own route types,
Compose fields and navigation library. Requires a Compose host with a
`SaveableStateRegistry`. There is no Rust, Whit Query or Navigation 3 runtime
dependency.

`RestorationHost` isolates the session; Compose and the OS handle saving its state.

## Navigation 3

Place the session boundary **outside** both the back stack and the display.
Use a stable, non-secret ID for the current signed-in session. Wait for that
ID before composing the scope. Change it on logout, even when the next user
signs in to the same account.

```kotlin
import whit.restore.RestorationHost

@Serializable
data class Edit(val productId: Long, val visitId: String) : NavKey

@Composable
fun Catalog(sessionId: String) {
    RestorationHost(sessionId) {
        val stack = rememberNavBackStack(Home)
        NavDisplay(
            backStack = stack,
            onBack = { stack.removeLastOrNull() },
            entryProvider = entryProvider {
                entry<Home> {
                    Products { id -> stack.add(Edit(id, UUID.randomUUID().toString())) }
                }
                entry<Edit> {
                    var name by rememberSaveable { mutableStateOf("") }
                    var preview by remember { mutableStateOf(false) }
                    TextField(name, onValueChange = { name = it })
                    Switch(preview, onCheckedChange = { preview = it })
                }
            },
        )
    }
}
```

Here `Home` is a serializable `NavKey`. Each push creates a fresh visit ID
and the restored stack retains it. Navigation 3's default saveable decorator
manages the lifetime of each entry. Keep that decorator if you supply your own
decorators. The name survives recreation and the preview is transient.

[Compose inputs](https://developer.android.com/reference/kotlin/androidx/compose/runtime/saveable/rememberSaveable.composable)
invalidate state during recomposition but do not verify the previous inputs
on restoration. Whit gives the entire subtree a saveable registry keyed by
session. A different key starts fresh and drops the prior registry once the
composition commits. The app still validates resource access and resolves
deleted products after its data source has loaded.

## Custom tabs and overlays

```kotlin
import whit.restore.rememberVisitStateHolder

val holder = rememberVisitStateHolder(tabs.map { it.visitId })
holder.SaveableStateProvider(selected.visitId) {
    Editor(selected.productId)
}
```

Keep the holder above the changing content. Supply all live IDs, including
hidden tabs, and use those exact strings as provider keys. Use an immutable
list or observable Compose state. Blank or duplicate live IDs and non-string or blank provider keys are rejected.
Prefer rendering IDs already in navigation. As in [Swift](../swift), a
provider rendered before registration keeps its fields in memory until a
committed navigation change registers the visit. It is then promoted without
remounting the editor. Compose logs a warning once per pending provider, since
it cannot observe arbitrary changes to a saveable field. Keep IDs during a
pending back gesture. Once a committed update drops an ID, the holder discards that
visit's saved state. An outgoing visit can finish its animation but cannot
resume saving even if its ID is re-added; use a fresh ID for a new presentation. Persist the
tab list and selection using the host's navigation mechanism. While data is
loading, keep the restored IDs until the app has enough information to
validate them.

## A new post in the same editor

Give each new post a fresh visit ID even when the screen stays on display.
Keep the ID in the navigation state so the same unfinished post survives a
task restoration. A fixed key such as `"new-post"` cannot distinguish two
posts that replace one another in the same composition.

```kotlin
var post by rememberSaveable { mutableStateOf<String?>(null) }
val holder = rememberVisitStateHolder(listOfNotNull(post))
Button(onClick = { post = UUID.randomUUID().toString() }) { Text("New post") }
post?.let { visit ->
    holder.SaveableStateProvider(visit) {
        var body by rememberSaveable { mutableStateOf("") }
        PostEditor(
            body = body,
            onChange = { body = it },
            onDiscard = { if (post == visit) post = null },
            onSent = { if (post == visit) post = UUID.randomUUID().toString() },
        )
    }
}
```

Place this inside the session scope. Here `PostEditor` calls `onSent` on
the main thread only after a successful send. Keep the same visit on failure.
The ID checks prevent a delayed callback from clearing a newer post.
The [Catalog sample](../../examples/catalog/mobile#try-android-restoration)
simulates sending and immediately opens the next blank editor.

## Field identity

Use Compose's positional `rememberSaveable` and its standard savers. Give
distinct visits separate IDs, not shared field keys. Whit delegates encoding,
restoration and saver validation to Compose; multiple save providers under one
registry key are allowed by the native registry, so Whit does not treat that as
a type or duplicate-key error.

## Limits and checks

The host's saved instance state handles configuration changes and
system-initiated process death when the OS restores the task. Removing the
task or force-stopping the app can drop the state. The
[Swift host](../swift#window-lifetime) follows the same rule through the scene
session: the system ending the app restores, the user closing it starts over.
Store only small, non-sensitive fields and identifiers. Use durable storage for documents and
anything that must survive task removal.

From the repository root run `gradle -p restore/kotlin check jar` with Java 17
or 21 and Gradle 8.14.3. Add the main JAR from `restore/kotlin/build/libs` to
a Compose app, or include the Kotlin sources. Checks rebuild headless Compose
trees from saved registries and use the real Navigation 3 decorator. They do
not launch an Android device.
