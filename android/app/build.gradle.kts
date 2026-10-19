import java.util.Properties

plugins {
    id("com.android.application")
}

android {
    namespace = "vn.cpfs.app"
    compileSdk = 36
    // The NDK of tools/.platforms: strips the agent's library in the APK.
    ndkVersion = "28.2.13676358"

    defaultConfig {
        applicationId = "vn.cpfs.app"
        minSdk = 34
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    // The release key lives outside the repository (tools/build-android.sh makes it once);
    // without it the release build stays unsigned.
    val keystore = rootProject.file("../tools/.platforms/android-release.properties")
    if (keystore.exists()) {
        val props = Properties().apply { keystore.inputStream().use { load(it) } }
        signingConfigs {
            create("release") {
                storeFile = rootProject.file(props.getProperty("storeFile"))
                storePassword = props.getProperty("storePassword")
                keyAlias = props.getProperty("keyAlias")
                keyPassword = props.getProperty("keyPassword")
            }
        }
        buildTypes.getByName("release").signingConfig = signingConfigs.getByName("release")
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    lint {
        abortOnError = true
        checkDependencies = true
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
