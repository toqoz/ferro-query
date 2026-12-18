pluginManagement {
    includeBuild("../../../../cli/gradle")
    repositories { google(); mavenCentral(); gradlePluginPortal() } }
dependencyResolutionManagement { repositories { google(); mavenCentral() } }
rootProject.name = "Catalog"
include(":core")
