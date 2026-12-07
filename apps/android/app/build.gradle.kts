import org.apache.tools.ant.taskdefs.condition.Os

plugins {
    id("com.android.application")
    alias(libs.plugins.compose.compiler)
    alias(libs.plugins.hilt)
    alias(libs.plugins.ksp)
}

// CC-safe task class
abstract class BuildRustJniTask : Exec() {
    @get:Internal
    abstract val ndkDir: DirectoryProperty

    @get:Internal
    abstract val envNdkHome: Property<String>

    @get:Input
    abstract val targetAbis: ListProperty<String>

    init {
        val cargoCommand = if (Os.isFamily(Os.FAMILY_WINDOWS)) "cargo.exe" else "cargo"
        description = "Builds the Rust JNI library for supported architectures."
        executable(cargoCommand)
    }

    override fun exec() {
        val path = ndkDir.orNull?.asFile?.absolutePath ?: envNdkHome.orNull
        if (path != null) {
            environment("NDK_HOME", path)
        } else {
            throw GradleException("NDK not found. Install NDK 30.0.14904198 or set NDK_HOME.")
        }
        val abis = targetAbis.get()
        args(buildList {
            add("ndk")
            abis.forEach { abi ->
                add("-t")
                add(abi)
            }
            addAll(listOf("-o", "../jniLibs", "build", "--release"))
        })
        super.exec()
    }
}

val resolvedAbisProvider = providers.gradleProperty("aetherAbis")
    .map { prop -> prop.split(",").map { it.trim() }.filter { it.isNotEmpty() } }
    .orElse(listOf("arm64-v8a", "x86_64"))

android {
    namespace = "com.aetheros"
    compileSdk = 36
    ndkVersion = "30.0.14904198"

    defaultConfig {
        applicationId = "com.aetheros"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "1.0"
        ndk {
            abiFilters += resolvedAbisProvider.get()
        }
    }

    signingConfigs {
        create("release") {
            val storePath = System.getenv("AETHER_KEYSTORE_PATH")
            if (!storePath.isNullOrBlank()) {
                storeFile = file(storePath)
                storePassword = System.getenv("AETHER_KEYSTORE_PASS") ?: ""
                keyAlias = System.getenv("AETHER_KEY_ALIAS") ?: "aether"
                keyPassword = System.getenv("AETHER_KEY_PASS") ?: ""
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = if (!System.getenv("AETHER_KEYSTORE_PATH").isNullOrBlank()) {
                signingConfigs.getByName("release")
            } else {
                null
            }
        }
    }
    buildFeatures {
        compose = true
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    compilerOptions {
        freeCompilerArgs.add("-Xannotation-default-target=param-property")
    }
}

val buildRustJni = tasks.register<BuildRustJniTask>("buildRustJni") {
    val rustDir = layout.projectDirectory.dir("src/main/rust")
    workingDir(rustDir)
    inputs.dir(rustDir)
    outputs.dir(layout.projectDirectory.dir("src/main/jniLibs"))

    ndkDir.set(androidComponents.sdkComponents.ndkDirectory)
    envNdkHome.set(providers.environmentVariable("NDK_HOME"))
    targetAbis.set(resolvedAbisProvider)
}

tasks.matching { it.name.contains("merge", ignoreCase = true) && it.name.contains("JniLibFolders", ignoreCase = true) }.configureEach {
    dependsOn(buildRustJni)
}

gradle.taskGraph.whenReady {
    val releasePackaging = allTasks.any {
        it.project == project &&
            it.name.contains("Release") &&
            (it.name.startsWith("assemble") || it.name.startsWith("bundle") || it.name.startsWith("package"))
    }
    if (releasePackaging &&
        (System.getenv("AETHER_KEYSTORE_PATH").isNullOrBlank() ||
            System.getenv("AETHER_KEYSTORE_PASS").isNullOrBlank())
    ) {
        throw GradleException(
            "Unsigned or debug-signed Release builds are forbidden. Set AETHER_KEYSTORE_PATH, AETHER_KEYSTORE_PASS, AETHER_KEY_ALIAS, and AETHER_KEY_PASS."
        )
    }
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.appcompat)
    implementation(libs.com.google.android.material)
    implementation(libs.androidx.constraintlayout)

    // Networking
    implementation(libs.retrofit)
    implementation(libs.retrofit.converter.gson)

    // Security (for Keystore + Biometrics)
    implementation(libs.androidx.security.crypto)
    implementation(libs.androidx.biometric)

    // Background Tasks
    implementation(libs.androidx.work.runtime.ktx)
    
    // Compose
    val composeBom = platform(libs.androidx.compose.bom)
    implementation(composeBom)
    androidTestImplementation(composeBom)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.ui.tooling.preview)
    implementation(libs.androidx.compose.material.icons.extended)
    debugImplementation(libs.androidx.compose.ui.tooling)
    
    // Dagger Hilt
    implementation(libs.hilt.android)
    ksp(libs.hilt.compiler)
    implementation(libs.hilt.navigation.compose)
    implementation(libs.androidx.hilt.work)
    ksp(libs.androidx.hilt.compiler)
    
    // Media3 (ExoPlayer)
    implementation(libs.androidx.media3.exoplayer)
    implementation(libs.androidx.media3.ui)

    // QR Scanner (ZXing Embedded)
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")

    // Navigation 3
    implementation(libs.androidx.navigation3.runtime)
    implementation(libs.androidx.navigation3.ui)
    implementation(libs.androidx.lifecycle.viewmodel.navigation3)

    // Unit testing
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.10.2")
}

