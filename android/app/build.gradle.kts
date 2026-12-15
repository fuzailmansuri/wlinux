import java.util.Properties
import javax.inject.Inject
import org.gradle.process.ExecOperations

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// Release key lives outside git (see android/keystore.properties, gitignored).
val keystoreProps = Properties().apply {
    val f = rootProject.file("keystore.properties")
    if (f.exists()) f.inputStream().use { load(it) }
}

android {
    namespace = "org.wlinux.app"
    compileSdk = 36
    ndkVersion = "30.0.16248370"

    defaultConfig {
        applicationId = "org.wlinux.app"
        minSdk = 24
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        // Only the ABIs libwlinux is built for: a library's .so for another ABI
        // must not let such devices install an APK that cannot start.
        ndk {
            abiFilters += providers.gradleProperty("wlinux.abis").orNull
                ?.split(',')?.map { it.trim() }?.filter { it.isNotEmpty() }
                ?: listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        }
    }

    signingConfigs {
        if (keystoreProps.isNotEmpty()) {
            create("release") {
                storeFile = file(keystoreProps.getProperty("storeFile"))
                storePassword = keystoreProps.getProperty("storePassword")
                keyAlias = keystoreProps.getProperty("keyAlias")
                keyPassword = keystoreProps.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            signingConfig = signingConfigs.findByName("release")
            // A download-and-install APK: shrink the Compose code (the default
            // rules keep `native` methods, the only names Rust binds to).
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        }
    }

    // Compress libwlinux in the APK (one copy per ABI is 7–16 MB); Android
    // extracts only the device's ABI at install.
    packaging { jniLibs { useLegacyPackaging = true } }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
    }

    // The Linux machine reads these straight from the APK.
    androidResources { noCompress += listOf("cwz", "img", "erofs") }
}

dependencies {
    // Newest Compose BOM whose libraries build against the installed android-36
    // platform (BOM 2026.08.00 and later need compileSdk 37).
    implementation(platform("androidx.compose:compose-bom:2026.06.01"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.activity:activity-compose:1.13.0")
}

// ---------------------------------------------------------------- Rust
// libwlinux.so (crates/jni) via cargo-ndk, and assets/rootfs from userland/.
// Gradle already runs inside scripts/build (lock + 2-core cap), so these
// tasks call cargo directly: calling scripts/build here would deadlock on
// the lock it already holds. Cargo decides what to rebuild, so the tasks
// always run (a no-op cargo build takes about a second).
//
// ABIs: debug builds arm64-v8a only, release all three; override with
// -Pwlinux.abis=arm64-v8a,x86_64,armeabi-v7a. armeabi-v7a runs wasm on
// wasmtime's Pulley interpreter (Cranelift has no 32-bit ARM backend);
// wasmtime selects Pulley by itself on that target.

val repoRoot: File = rootProject.projectDir.parentFile
val allAbis = listOf("arm64-v8a", "x86_64", "armeabi-v7a")

abstract class CargoNdk : DefaultTask() {
    @get:Input abstract val abis: ListProperty<String>
    @get:Input abstract val release: Property<Boolean>
    @get:Internal abstract val workspace: DirectoryProperty
    @get:OutputDirectory abstract val outputDir: DirectoryProperty
    @get:Inject abstract val exec: ExecOperations

    init {
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun build() {
        val out = outputDir.get().asFile
        out.deleteRecursively() // drop ABIs that are no longer requested
        val args = listOf("cargo", "ndk") + abis.get().flatMap { listOf("-t", it) } +
            listOf("--platform", "24", "-o", out.path, "build", "-p", "wlx-jni") +
            (if (release.get()) listOf("--release") else emptyList())
        exec.exec {
            workingDir = workspace.get().asFile
            commandLine(args)
        }
    }
}

/**
 * assets/rootfs: /bin/<app>.wasm, /etc/apps/<app>.toml, /usr/share/icons/<app>.png, userland/rootfs/.
 * assets/licenses.txt: [licenses] concatenated, in order.
 */
abstract class UserlandRootfs : DefaultTask() {
    @get:Internal abstract val userland: DirectoryProperty
    @get:Internal abstract val licenses: ConfigurableFileCollection
    @get:OutputDirectory abstract val outputDir: DirectoryProperty
    @get:Inject abstract val exec: ExecOperations

    /** Not in the APK: Linux has the real ssh (apk add openssh), and paint was of no use. */
    private val leftOut = listOf("ssh", "paint")

    init {
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun assemble() {
        val src = userland.get().asFile
        exec.exec {
            workingDir = src
            commandLine(listOf("cargo", "build", "--release", "--workspace", "--exclude", "icongen") + leftOut.flatMap { listOf("--exclude", it) })
        }
        // Where cargo put the modules: scripts/build sets an absolute CARGO_TARGET_DIR.
        val target = System.getenv("CARGO_TARGET_DIR")?.let { src.resolve(it) } ?: src.resolve("target")
        val wasmDir = target.resolve("wasm32-wasip1/release")

        val out = outputDir.get().asFile
        out.deleteRecursively()
        val root = out.resolve("rootfs")
        src.resolve("rootfs").takeIf { it.isDirectory }?.copyRecursively(root)
        val apps = src.listFiles().orEmpty().filter { it.resolve("app.toml").isFile && it.name !in leftOut }.sortedBy { it.name }
        var packed = 0
        for (app in apps) {
            val name = app.name
            val wasm = wasmDir.resolve("$name.wasm")
            if (!wasm.isFile) {
                logger.warn("rootfs: $wasm was not built; leaving out $name")
                continue
            }
            wasm.copyTo(root.resolve("bin/$name.wasm"))
            app.resolve("app.toml").copyTo(root.resolve("etc/apps/$name.toml"))
            app.resolve("icon.png").takeIf { it.isFile }?.copyTo(root.resolve("usr/share/icons/$name.png"))
            packed++
        }
        logger.lifecycle("rootfs: $packed of ${apps.size} apps packed")

        out.resolve("licenses.txt").writeText(licenses.files.joinToString("\n") { it.readText() })
    }
}

/**
 * assets/machine, the Linux machine (crates/machine): its boot files, Alpine's system disk, and
 * the kernel compiled for each 64-bit ABI. scripts/kernel fetches them into target/machine.
 * assets/pages: android/pages, from scripts/pages.
 */
abstract class LinuxAssets : DefaultTask() {
    @get:Input abstract val abis: ListProperty<String>
    @get:Internal abstract val workspace: DirectoryProperty
    @get:OutputDirectory abstract val outputDir: DirectoryProperty
    @get:Inject abstract val exec: ExecOperations

    init {
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun assemble() {
        val machine = workspace.get().asFile.resolve("target/machine")
        val kernel = machine.resolve("kernel.wasm")
        if (!kernel.isFile) throw GradleException("The Linux kernel is missing: run scripts/kernel first")
        val pages = workspace.get().asFile.resolve("target/pages")
        if (!pages.isDirectory) throw GradleException("The app's pages are missing: run scripts/pages first")
        val abis64 = abis.get().filter { it != "armeabi-v7a" }
        exec.exec {
            workingDir = workspace.get().asFile
            commandLine(
                listOf("cargo", "run", "--release", "-p", "wlx-machine", "--features", "cross", "--example", "precompile", "--") +
                    listOf(kernel.path, machine.path) + abis64
            )
        }
        val out = outputDir.get().asFile
        out.deleteRecursively()
        pages.copyRecursively(out.resolve("pages"))
        val assets = out.resolve("machine")
        machine.resolve("boot.wasm").copyTo(assets.resolve("boot.img"))
        (listOf("alpine.erofs") + abis64.map { "kernel-$it.cwz" }).forEach { machine.resolve(it).copyTo(assets.resolve(it)) }
    }
}

androidComponents {
    onVariants { variant ->
        val release = variant.buildType == "release"
        val variantAbis = providers.gradleProperty("wlinux.abis").orNull
            ?.split(',')?.map { it.trim() }?.filter { it.isNotEmpty() }
            ?: if (release) allAbis else listOf("arm64-v8a")
        val suffix = variant.name.replaceFirstChar { it.uppercase() }

        val ndk = tasks.register<CargoNdk>("cargoNdk$suffix") {
            abis.set(variantAbis)
            this.release.set(release)
            workspace.set(repoRoot)
        }
        val rootfs = tasks.register<UserlandRootfs>("rootfs$suffix") {
            userland.set(repoRoot.resolve("userland"))
            // The font's BSD-2 licence must ship in binaries; then the other notices.
            licenses.from(repoRoot.resolve("crates/display/src/font/LICENSE-spleen"), file("third-party-notices.txt"), file("gpl-2.0.txt"))
        }
        val linux = tasks.register<LinuxAssets>("linux$suffix") {
            abis.set(variantAbis)
            workspace.set(repoRoot)
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(ndk, CargoNdk::outputDir)
        variant.sources.assets?.addGeneratedSourceDirectory(rootfs, UserlandRootfs::outputDir)
        variant.sources.assets?.addGeneratedSourceDirectory(linux, LinuxAssets::outputDir)
    }
}
