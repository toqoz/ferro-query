pluginManagement {
    includeBuild("../../../../cli/gradle")
    repositories { google(); mavenCentral(); gradlePluginPortal() } }
dependencyResolutionManagement { repositories { google(); mavenCentral() } }
includeBuild("../../../../query/kotlin")
includeBuild("../../../../restore/kotlin")
rootProject.name = "Catalog"
include(":core")
