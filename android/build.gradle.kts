plugins {
    id("com.android.application") version "9.5.3" apply false
    // AGP 9 compiles Kotlin itself (built-in Kotlin, KGP 2.2.10 by default).
    // This plugin pulls Kotlin Gradle plugin 2.5.0 onto the build classpath,
    // so the built-in Kotlin compiler is 2.5.0 too.
    id("org.jetbrains.kotlin.plugin.compose") version "2.5.0" apply false
}
