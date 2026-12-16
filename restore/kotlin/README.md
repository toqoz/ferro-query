# Whit Restore for Compose

Scope a saveable navigation tree to a session. Keep the app's own route types,
Compose fields and navigation library. Requires a Compose host with a
`SaveableStateRegistry`. There is no Rust, Whit Query or Navigation 3 runtime
dependency.

## Navigation 3

Place the session boundary **outside** both the back stack and the display.
Use a stable, non-secret ID for the current signed-in session. Wait for that
ID before composing the scope. Change it on logout, even when the next user
signs in to the same account.

```kotlin
import whit.restore.RestorationScope

@Serializable
data class Edit(val productId: Long, val visitId: String) : NavKey

@Composable
fun Catalog(sessionId: String) {
    RestorationScope(sessionId) {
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
import whit.restore.rememberRestorationHolder

val holder = rememberRestorationHolder(tabs.map { it.visitId })
holder.SaveableStateProvider(selected.visitId) {
    Editor(selected.productId)
}
```

Keep the holder above the changing content. Supply all live IDs, including
hidden tabs, and use those exact strings as provider keys. Use an immutable
list or observable Compose state. Blank, duplicate and undeclared visit IDs
are rejected. Keep IDs during a pending back gesture. Once a committed
update drops an ID, the holder discards that visit's saved state. An
outgoing visit can finish its animation. Persist the tab list and selection
using the host's navigation mechanism. While data is loading, keep the
restored IDs until the app has enough information to validate them.

## Limits and checks

The host's saved instance state handles configuration changes and
system-initiated process death when the OS restores the task. Removing the
task or force-stopping the app can drop the state. Store only small,
non-sensitive fields and identifiers. Use durable storage for documents and
anything that must survive task removal.

From the repository root run `gradle -p restore/kotlin check jar` with Java 17
or 21 and Gradle 8.14.3. Add the main JAR from `restore/kotlin/build/libs` to
a Compose app, or include the Kotlin sources. Checks rebuild headless Compose
trees from saved registries and use the real Navigation 3 decorator. They do
not launch an Android device.
