plugins { `kotlin-dsl` }

repositories {
    google()
    mavenCentral()
    gradlePluginPortal()
}

dependencies {
    compileOnly("com.android.tools.build:gradle-api:8.12.3")
}

gradlePlugin {
    plugins {
        create("whit") {
            id = "dev.whit.build"
            implementationClass = "dev.whit.WhitPlugin"
        }
    }
}
