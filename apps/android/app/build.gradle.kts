plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// What scripts/build-phone.sh makes.
val core = rootDir.resolve("../../target/phone")

android {
    namespace = "io.beamspeak"
    compileSdk = 37

    defaultConfig {
        applicationId = "io.beamspeak"
        minSdk = 26
        targetSdk = 37
        versionCode = providers.gradleProperty("beamspeakCode").orElse("1").get().toInt()
        versionName = providers.gradleProperty("beamspeakVersion").orElse("0.0.0").get()
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    buildFeatures { compose = true }
    sourceSets.getByName("main") {
        kotlin.directories.add(core.resolve("bindings").path)
        jniLibs.directories.add(core.resolve("android").path)
        assets.directories.add(rootDir.resolve("../../crates/desktop/fonts").path)
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2026.09.00"))
    implementation("androidx.activity:activity-compose:1.13.0")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material3:material3")
    // For the bindings.
    implementation("net.java.dev.jna:jna:5.18.1@aar")
}
