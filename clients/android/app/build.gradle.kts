import javax.inject.Inject
import org.gradle.api.DefaultTask
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.FileSystemOperations
import org.gradle.api.provider.ListProperty
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.TaskAction

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.kotlin.serialization)
}

abstract class GenerateReaderAssets @Inject constructor(
    private val fileSystem: FileSystemOperations,
) : DefaultTask() {
    @get:InputDirectory
    abstract val sourceDirectory: DirectoryProperty

    @get:Input
    abstract val assetNames: ListProperty<String>

    @get:OutputDirectory
    abstract val outputDirectory: DirectoryProperty

    @TaskAction
    fun generate() {
        fileSystem.sync {
            from(sourceDirectory)
            include(assetNames.get())
            into(outputDirectory)
        }
    }
}

val generateReaderAssets = tasks.register<GenerateReaderAssets>("generateReaderAssets") {
    sourceDirectory.set(layout.projectDirectory.dir("../../../crates/plurxd/src/web"))
    assetNames.set(listOf("reader.js", "offline-reader.js", "offline-reader.html"))
    outputDirectory.set(layout.buildDirectory.dir("generated/reader-assets"))
}

// The fixed speech clip Settings → Developer times on-device captions with.
val generateCaptionAssets = tasks.register<GenerateReaderAssets>("generateCaptionAssets") {
    sourceDirectory.set(layout.projectDirectory.dir("../../../crates/plurxd-media-core/src/subtitle_models"))
    assetNames.set(listOf("self-test.wav"))
    outputDirectory.set(layout.buildDirectory.dir("generated/caption-assets"))
}

// The clips Settings → Help → Setup check plays, the Linux player's own.
val generateSetupCheckAssets = tasks.register<GenerateReaderAssets>("generateSetupCheckAssets") {
    sourceDirectory.set(layout.projectDirectory.dir("../../../clients/linux-player/plurx_player/checks"))
    assetNames.set(listOf("stereo.flac", "surround.m4a", "six.flac", "eight.flac", "levels.mp4", "alignment.mp4", "peak.mp4", "residual.mp4"))
    outputDirectory.set(layout.buildDirectory.dir("generated/setup-check-assets"))
}

/**
 * True when this invocation asked for release or signed profile capture.
 *
 * `signingConfigs { }` and `buildTypes { }` are both evaluated during
 * configuration, on every invocation — including `make android` and
 * `make android-test`, which run on machines that hold no signing material
 * and must keep working. So the requirement is keyed on the requested task
 * names rather than on the block being reached.
 *
 * Every Gradle entry point in this repository names its tasks explicitly
 * (`Makefile`: `:app:assembleDebug`, `testDebugUnitTest lintDebug`,
 * `assembleDebug assembleDebugAndroidTest`, `:app:assembleRelease`;
 * `scripts/ship-physical`: `:app:assembleRelease`), so no supported path
 * packages the release variant without a "Release" task name; profile capture
 * names "ProfileCapture" explicitly and requires the same signing material;
 * tests/operations/test_android_credential_exposure.py scans the Makefile and
 * scripts/ to keep that true.
 */
// Gradle retains task options and their values here too. A debug test filter
// such as ReleaseProfileStatusTest is not a request to build a release.
var testSelectorExpected = false
val requestedTaskNames = gradle.startParameter.taskNames.mapNotNull { argument ->
    when {
        testSelectorExpected -> {
            testSelectorExpected = false
            null
        }
        argument == "--tests" -> {
            testSelectorExpected = true
            null
        }
        argument.startsWith("--") -> null
        else -> argument.substringAfterLast(':')
    }
}
val releaseTaskRequested: Boolean =
    requestedTaskNames.any { it.contains("Release") || it.contains("ProfileCapture") }

/**
 * Resolve one piece of release signing material, or fail the build naming it.
 *
 * The signing material never enters the repository: it is streamed into the
 * build environment from the fleet vault, the same way the Forgejo registry
 * token is. There is deliberately no default and no fallback to the debug
 * keystore. A debug-signed "release" installs happily on a test device, so the
 * mistake stays invisible until the first properly signed build refuses to
 * upgrade it in place and every device in the fleet needs an uninstall first;
 * Play refuses such an artifact outright. Failing here, while the mistake
 * costs one shell variable, is the cheap moment.
 */
fun requiredSigningValue(name: String): String =
    (project.findProperty(name) as String? ?: System.getenv(name))
        ?.takeIf { it.isNotBlank() }
        ?: error(
            "release signing is not configured: $name is unset. " +
                "assembleRelease needs PLURX_ANDROID_KEYSTORE, " +
                "PLURX_ANDROID_KEYSTORE_PASSWORD, PLURX_ANDROID_KEY_ALIAS and " +
                "PLURX_ANDROID_KEY_PASSWORD; see docs/PUBLISHING.md section 5.1. " +
                "Use `make android` for a local debug build instead."
        )

/**
 * The store build number, derived from Git history by scripts/build-number
 * and never stored here: a stored versionCode that every client pull request
 * had to raise made any two of them conflict. A main build is numbered by its
 * first-parent position on main; a branch build by the main commit it is
 * based on. A release task passes `--release`, which refuses a shallow or
 * truncated history instead of shipping a wrong number; other builds degrade
 * to 1 with a warning. `-PplurxVersionCode=N` overrides it explicitly.
 */
val plurxVersionCode: Int = providers.gradleProperty("plurxVersionCode").orNull?.let { value ->
    value.toIntOrNull()?.takeIf { it > 0 } ?: error("plurxVersionCode must be a positive integer; found '$value'")
} ?: run {
    val script = rootDir.resolve("../../scripts/build-number")
    // Every release-signed variant (ProfileCapture included) gets the strict derivation.
    val release = releaseTaskRequested || requestedTaskNames.any { it.contains("release") }
    val derived = providers.exec {
        commandLine(listOfNotNull(script.absolutePath, "--release".takeIf { release }))
        workingDir = rootDir
        isIgnoreExitValue = true
    }
    val diagnostics = derived.standardError.asText.get().trim()
    if (derived.result.get().exitValue != 0) {
        error("scripts/build-number failed: $diagnostics")
    }
    if (diagnostics.isNotEmpty()) logger.warn(diagnostics)
    derived.standardOutput.asText.get().trim().toInt()
}

val robolectricRepositoryOverride = providers.systemProperty("robolectric.dependency.repo.url")

android {
    namespace = "tv.plurx.app"
    compileSdk = 37

    defaultConfig {
        applicationId = "tv.plurx.app"
        // Certificate rotation preserves existing data only on Android 9+.
        // All variants require API 28 so release distribution and development
        // builds share an explicit supported-platform policy.
        minSdk = 28
        targetSdk = 37
        versionCode = plurxVersionCode
        versionName = "0.13.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    // Explicit isolated instrumentation only; ordinary debug/release builds
    // keep their existing identities and test variant. Never installs over the
    // viewer's tv.plurx.app package.
    if (providers.gradleProperty("plurxIsolatedBudgetProbe").orNull == "true") {
        testBuildType = "capabilityProbe"
    }

    signingConfigs {
        create("release") {
            // Populated only when a release task was requested: reading the
            // four variables unconditionally would fail every debug build on
            // a machine without the key, and `signingConfigs { }` is
            // evaluated on every invocation. The guard is exact for this
            // repository because every Gradle entry point names its tasks
            // (see `releaseTaskRequested`), and an operations test keeps that
            // true.
            if (releaseTaskRequested) {
                storeFile = file(requiredSigningValue("PLURX_ANDROID_KEYSTORE"))
                storePassword = requiredSigningValue("PLURX_ANDROID_KEYSTORE_PASSWORD")
                keyAlias = requiredSigningValue("PLURX_ANDROID_KEY_ALIAS")
                keyPassword = requiredSigningValue("PLURX_ANDROID_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        create("capabilityProbe") {
            initWith(getByName("debug"))
            applicationIdSuffix = ".capabilityprobe"
            versionNameSuffix = "-capability-probe"
            matchingFallbacks += listOf("debug")
        }
        release {
            // `material-icons-extended` alone is several thousand vector assets
            // of which this app draws about twenty, and every library it pulls
            // in ships code for surfaces the viewer never opens. R8 removes
            // what nothing reaches; `shrinkResources` removes the drawables and
            // strings that go with it. `proguard-rules.pro` had been dead
            // configuration since the day it was written.
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            // The durable app signing key, never the debug key. `release` already clears
            // `debuggable`, which is what `adb shell run-as` follows; the
            // signer is a separate property and this is it.
            signingConfig = signingConfigs.getByName("release")
        }
        create("profileCapture") {
            initWith(getByName("release"))
            // Source-name profiles must be captured before R8 rewrites names.
            // Measurement and shipping still use the optimized release.
            isDebuggable = false
            isMinifyEnabled = false
            isShrinkResources = false
            versionNameSuffix = "-profile-capture"
            signingConfig = signingConfigs.getByName("release")
            matchingFallbacks += listOf("release")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    defaultConfig {
        // Public Firebase application configuration, never provider credentials or a home proof.
        listOf("PROJECT_ID", "APPLICATION_ID", "API_KEY", "SENDER_ID").forEach { field ->
            val value = providers.gradleProperty("cinemaFirebase" + field.lowercase().split('_').joinToString("") { it.replaceFirstChar(Char::uppercase) }).orNull.orEmpty()
            require(value.matches(Regex("[A-Za-z0-9_:.\\-]*"))) { "Invalid Cinema Firebase application configuration" }
            buildConfigField("String", "CINEMA_FIREBASE_" + field, "\"" + value + "\"")
        }
    }
    buildFeatures {
        buildConfig = true
        compose = true
    }
    testOptions {
        unitTests.isIncludeAndroidResources = true
        unitTests.all {
            // 512 MiB exhausted the heap in run 22783. At 1 GiB, the long-lived
            // worker reached 3.6 GiB RSS and the build slice killed it (22796).
            // Recycle between groups of classes to release native memory too.
            it.maxHeapSize = "1g"
            it.forkEvery = 32
            // Robolectric downloads framework jars outside Gradle's repositories.
            it.systemProperty(
                "robolectric.dependency.repo.url",
                robolectricRepositoryOverride
                    .orElse("https://maven-central.storage-download.googleapis.com/maven2/").get(),
            )
        }
    }
    sourceSets {
        // Shared JVM resources: player-input-contract.json and
        // playback-info-fields.json are consumed directly from tests/playback.
        getByName("test").resources.directories.add("../../../tests/contracts")
        getByName("test").resources.directories.add("../../../tests/playback")
        // tests/sharing/protocol-cases.json: the Shared wire rows every port reads.
        getByName("test").resources.directories.add("../../../tests/sharing")
        getByName("test").resources.directories.add("../../../crates/plurx-core/tests/fixtures")
    }
}

androidComponents {
    onVariants(selector().all()) { variant ->
        variant.sources.assets?.addGeneratedSourceDirectory(
            generateReaderAssets,
            GenerateReaderAssets::outputDirectory,
        )
        variant.sources.assets?.addGeneratedSourceDirectory(
            generateCaptionAssets,
            GenerateReaderAssets::outputDirectory,
        )
        variant.sources.assets?.addGeneratedSourceDirectory(
            generateSetupCheckAssets,
            GenerateReaderAssets::outputDirectory,
        )
    }
}

// Match the instrumented API 35 SDK used by the FileProvider Robolectric test.
// Resolve it through Gradle so the normal dependency cache covers JVM startup.
val robolectricSdk = configurations.create("robolectricSdk") {
    isCanBeConsumed = false
    isTransitive = false
}
dependencies {
    add(robolectricSdk.name, "org.robolectric:android-all-instrumented:15-robolectric-13954326-i7@jar")
}
val robolectricSdkDirectory = layout.buildDirectory.dir("robolectric/sdks")
val prepareRobolectricSdk = tasks.register<Sync>("prepareRobolectricSdk") {
    from(robolectricSdk)
    into(robolectricSdkDirectory)
}
tasks.withType<Test>().configureEach {
    // An explicit repository override uses Robolectric's own resolver.
    if (!robolectricRepositoryOverride.isPresent) {
        dependsOn(prepareRobolectricSdk)
        inputs.dir(robolectricSdkDirectory)
        systemProperty("robolectric.offline", "true")
        systemProperty("robolectric.dependency.dir", robolectricSdkDirectory.get().asFile.absolutePath)
    }
}

dependencies {
    implementation(libs.zxing.core)
    implementation(libs.firebase.messaging)
    implementation(libs.androidx.core.ktx)
    // The fold's posture and position (ui/WindowFold.kt). Already on the
    // runtime classpath through Compose; declared because the app reads it.
    implementation(libs.androidx.window)
    implementation(libs.androidx.profileinstaller)
    implementation(libs.androidx.activity.compose)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.ui)
    implementation(libs.androidx.ui.graphics)
    implementation(libs.androidx.ui.tooling.preview)
    implementation(libs.androidx.material3)
    implementation(libs.androidx.material.icons)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.navigation.compose)
    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.kotlinx.serialization.json)

    implementation(libs.media3.exoplayer)
    implementation(libs.media3.exoplayer.hls)
    implementation(libs.media3.ui)
    implementation(libs.media3.session)
    implementation(libs.media3.datasource.okhttp)

    implementation(libs.retrofit)
    implementation(libs.retrofit.serialization)
    implementation(libs.okhttp)
    implementation(libs.okhttp.logging)

    implementation(libs.coil.compose)
    implementation(libs.datastore.preferences)
    implementation(libs.google.code.scanner)

    testImplementation(libs.junit)
    testImplementation(libs.robolectric)
    // Compose UI tests on Robolectric: the playback-info screenshot host
    // (PlaybackInfoScreenshotTest) renders the real panel off-device.
    testImplementation(platform(libs.androidx.compose.bom))
    testImplementation(libs.androidx.ui.test.junit4)
    // The androidTest versions, so ui-test resolves the same test stack.
    testImplementation(libs.androidx.test.espresso)
    testImplementation(libs.androidx.test.ext.junit)
    testImplementation(libs.androidx.test.runner)
    // The reporter's rules are about ordering and backoff, so its tests drive
    // a virtual clock rather than waiting out real seconds.
    testImplementation(libs.kotlin.test.junit)
    testImplementation(libs.kotlinx.coroutines.test)
    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.espresso)
    androidTestImplementation(platform(libs.androidx.compose.bom))
    androidTestImplementation(libs.androidx.ui.test.junit4)
    debugImplementation(libs.androidx.ui.test.manifest)
    // Isolated physical Compose tests need the same host activity as debug.
    add("capabilityProbeImplementation", libs.androidx.ui.test.manifest)
}
