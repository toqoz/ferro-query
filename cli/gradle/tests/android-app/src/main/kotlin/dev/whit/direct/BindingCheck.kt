package dev.whit.direct

import androidx.compose.runtime.Composable
import uniffi.whit_catalog.DirectoryQueries
import whit.query.QueryPosition
import whit.restore.RestorationHost

// Compilation must consume both Whit's generated Kotlin root and the two
// pinned Kotlin adapter source sets, with no handwritten source-copy tasks.
class BindingCheck(val queries: DirectoryQueries, val position: QueryPosition)

@Composable
fun RestoreCheck() {
    RestorationHost("build-check") {}
}
