plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

// The one place the application id is set. `dev.mast.app` is a placeholder
// until a real id is chosen; the Kotlin package name is separate and needn't change.
val mastApplicationId = "dev.mast.app"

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
        // The ABIs scripts/android-build-core.sh builds the core for.
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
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
