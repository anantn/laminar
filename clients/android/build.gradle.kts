plugins {
    id("com.android.application") version "9.5.3"
    id("org.jetbrains.kotlin.plugin.compose") version "2.4.21"
}
// android.sh builds the native library first. Everything built stays in target/.
val out = file("../../target/android")
layout.buildDirectory = out.resolve("gradle")
android {
    namespace = "in.kix.laminar"
    compileSdk = 36
    buildToolsVersion = "36.0.0"
    defaultConfig {
        applicationId = System.getenv("APP_ID") ?: "com.dreambard.laminar"
        minSdk = 30 // Android 11, the first with low-latency decoding.
        targetSdk = 36
        // The commit's time in minutes, as in the Apple apps: a phone takes no older one over a newer one.
        versionCode = (providers.exec { commandLine("git", "log", "-1", "--format=%ct"); isIgnoreExitValue = true }.standardOutput.asText.get().trim().toLongOrNull()?.div(60) ?: 1).toInt()
        versionName = Regex("(?m)^version = \"(.*)\\.0\"").find(file("../../Cargo.toml").readText())!!.groupValues[1]
        // Only the release's own APK has a next version to look for (Updates.kt). Another keystore's couldn't be put over it.
        buildConfigField("boolean", "OURS", "${System.getenv("UPDATES") == "1" && System.getenv("LAMINAR_KEYSTORE") != null && file("../../tools/updates/public.key").exists()}")
        ndk { abiFilters += "arm64-v8a" }
    }
    // For other people: with the one key that every later version has to have too (android.sh says how to make it).
    // Without it, with this machine's debug key, for your own phone.
    val key = System.getenv("LAMINAR_KEYSTORE")
    if (key != null) signingConfigs.create("ours") {
        storeFile = file(key)
        storePassword = System.getenv("LAMINAR_KEYSTORE_PASSWORD")
        keyAlias = "laminar"
        keyPassword = System.getenv("LAMINAR_KEYSTORE_PASSWORD")
    }
    buildFeatures.buildConfig = true
    buildTypes.getByName("release") {
        isMinifyEnabled = true
        isShrinkResources = true
        proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        signingConfig = signingConfigs.getByName(if (key != null) "ours" else "debug")
    }
    sourceSets["main"].jniLibs.directories += out.resolve("jni").path
    sourceSets["main"].assets.directories += file("../icons").path
    sourceSets["main"].assets.directories += out.resolve("notices").path
}
dependencies {
    // The last one for compileSdk 36. The next ones ask for 37.
    implementation(platform("androidx.compose:compose-bom:2026.06.01"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.13.1")
    // Reads the QR code on a new device (Scan.kt).
    implementation("androidx.camera:camera-camera2:1.7.0")
    implementation("androidx.camera:camera-view:1.7.0")
    implementation("com.google.zxing:core:3.6.0")
    // The camera's preview asks for their first versions, from 2019, which Google Play reports as outdated.
    constraints {
        implementation("androidx.appcompat:appcompat:1.8.0")
        implementation("androidx.fragment:fragment:1.9.2")
    }
}
