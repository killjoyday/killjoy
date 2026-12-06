plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

import java.util.Properties

// The one place the application id is set. It must never change once the app is
// on a phone: Android treats a different id as a different app, with none of the
// first one's rules or history. The Kotlin package name (`dev.mast.app`) is
// separate and needn't match.
val mastApplicationId = "net.callumalpass.mast"

// The release signing key is kept outside the repository. This file names the
// keystore and its passwords (see android/README.md). Without it, release
// builds come out unsigned and can't be installed.
val signingFile = file(
    System.getenv("MAST_ANDROID_SIGNING")
        ?: "${System.getProperty("user.home")}/.config/mast/android-signing.properties",
)
val signing = Properties().apply { if (signingFile.exists()) signingFile.inputStream().use(::load) }

// The Rust core: scripts/android-build-core.sh builds libmast_ffi.so into
// jniLibs and generates the Kotlin bindings into build/. Neither is committed.
val repoRoot: File = rootDir.parentFile
val uniffiBindings = layout.buildDirectory.dir("generated/uniffi/kotlin")

val buildRustCore by tasks.registering(Exec::class) {
    description = "Builds the Rust core for Android and generates its Kotlin bindings."
    workingDir = repoRoot
    commandLine("bash", "scripts/android-build-core.sh")
    inputs.file(repoRoot.resolve("scripts/android-build-core.sh"))
    inputs.files(repoRoot.resolve("Cargo.toml"), repoRoot.resolve("Cargo.lock"))
    // mast-ffi and every crate it is built from.
    inputs.dir(repoRoot.resolve("crates"))
    outputs.dir(file("src/main/jniLibs"))
    outputs.dir(uniffiBindings)
}

android {
    namespace = "dev.mast.app"
    compileSdk = 36

    defaultConfig {
        applicationId = mastApplicationId
        minSdk = 28
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
    }

    signingConfigs {
        if (signingFile.exists()) {
            create("release") {
                storeFile = file(signing.getProperty("storeFile"))
                storePassword = signing.getProperty("storePassword")
                keyAlias = signing.getProperty("keyAlias")
                keyPassword = signing.getProperty("keyPassword")
            }
        }
    }

    // scripts/android-build-core.sh builds the core for both ABIs. Debug builds
    // carry both, so they run on the x86_64 emulator; release builds are for
    // phones and carry arm64 only.
    buildTypes {
        debug {
            // -Pmast.abis=x86_64 leaves the other ABI out: about half the
            // size, for an emulator that is short of space.
            val abis = (findProperty("mast.abis") as String?)?.split(",") ?: listOf("arm64-v8a", "x86_64")
            ndk { abiFilters += abis }
        }
        release {
            isMinifyEnabled = false
            ndk { abiFilters += "arm64-v8a" }
            signingConfig = signingConfigs.findByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
    }

    sourceSets["main"].java.srcDir(uniffiBindings)
}

kotlin {
    jvmToolchain(17)
}

tasks.named("preBuild") { dependsOn(buildRustCore) }

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2025.10.01")
    implementation(composeBom)
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.activity:activity-compose:1.11.0")
    implementation("androidx.core:core-ktx:1.17.0")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.9.4")
    // UniFFI's Kotlin bindings call the Rust library through JNA.
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    testImplementation("junit:junit:4.13.2")
}
