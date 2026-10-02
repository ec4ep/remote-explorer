plugins {
    id("com.android.application")
}

android {
    namespace = "vn.cpfsspike.probe"
    compileSdk = 36
    defaultConfig {
        // Spike-only package name, so the product's future name is not used up (R8 registration rule).
        applicationId = "vn.cpfsspike.probe"
        minSdk = 34
        targetSdk = 36
        versionCode = 1
        versionName = "0.1-spike"
        ndk { abiFilters += "arm64-v8a" }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation("androidx.work:work-runtime:2.12.0")
    // UniFFI's Kotlin bindings call native code through JNA (5.12.0 or newer required).
    implementation("net.java.dev.jna:jna:5.19.1@aar")
}
