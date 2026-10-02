// AGP 9.4: Kotlin is built in, no org.jetbrains.kotlin.android plugin
// https://developer.android.com/build/migrate-to-built-in-kotlin
plugins {
    id("com.android.application") version "9.4.0" apply false
}
