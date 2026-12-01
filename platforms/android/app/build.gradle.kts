// Приложение sandbox для Android (Б-14).
//
// Rust → libsandbox.so собирает cargo-ndk из задачи `cargoNdk<Вариант>` перед упаковкой:
// debug-вариант — отладочная сборка Rust, release — `--release`. Ассеты — папка `assets`
// корня репозитория, как на других платформах.
//
// [C++] Аналог CMake ExternalProject: Gradle не знает о Rust, он вызывает cargo как внешнюю
// команду и забирает готовые .so из папки вывода.

import javax.inject.Inject

plugins {
    id("com.android.application")
}

/** Корень репозитория: platforms/android → ../.. */
val repoDir: File = rootDir.resolve("../..").canonicalFile

/** ABI сборки. arm64-v8a — все современные телефоны и эмулятор на Apple Silicon. */
val rustAbis = listOf("arm64-v8a")

android {
    namespace = "com.istok.sandbox"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.istok.sandbox"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += rustAbis }
    }

    buildTypes {
        release {
            // Классы GameActivity вызываются из Rust через JNI: R8 их бы удалил
            isMinifyEnabled = false
            // Подпись релиза — из переменных окружения, без них AAB/APK не подписаны
            System.getenv("ISTOK_KEYSTORE")?.let { keystore ->
                signingConfig = signingConfigs.create("release") {
                    storeFile = file(keystore)
                    storePassword = System.getenv("ISTOK_KEYSTORE_PASSWORD")
                    keyAlias = System.getenv("ISTOK_KEY_ALIAS")
                    keyPassword = System.getenv("ISTOK_KEY_PASSWORD")
                }
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // Ассеты читаются через AAssetManager, сжатые тоже; не сжимаем уже сжатое
    androidResources {
        noCompress += listOf("ktx2", "png", "jpg", "ogg", "mp3")
    }
}

dependencies {
    // Версия задана крейтом android-activity (его README): =0.6.1 → GameActivity 4.4.0.
    // Меняется вместе с версией крейта в Cargo.toml, иначе приложение падает при запуске.
    implementation("androidx.games:games-activity:4.4.0")
    // GameActivity — наследник AppCompatActivity; тема Theme.AppCompat — отсюда
    implementation("androidx.appcompat:appcompat:1.7.1")
}

/** Сборка libsandbox.so через cargo-ndk. */
abstract class CargoNdk : DefaultTask() {
    @get:Input abstract val release: Property<Boolean>
    @get:Input abstract val abis: ListProperty<String>
    @get:Internal abstract val repoRoot: DirectoryProperty
    @get:OutputDirectory abstract val outputDir: DirectoryProperty
    @get:Inject abstract val exec: ExecOperations

    init {
        // Изменения в Rust отслеживает сам cargo: задача запускается всегда, cargo решает,
        // пересобирать ли
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun build() {
        val command = mutableListOf("cargo", "ndk")
        abis.get().forEach { command += listOf("-t", it) }
        command += listOf("-P", "26", "-o", outputDir.get().asFile.path)
        command += listOf("build", "-p", "sandbox", "--lib")
        if (release.get()) command += "--release"
        exec.exec {
            workingDir = repoRoot.get().asFile
            commandLine(command)
        }
    }
}

androidComponents {
    onVariants { variant ->
        val name = variant.name.replaceFirstChar { it.uppercase() }
        val cargo = tasks.register<CargoNdk>("cargoNdk$name") {
            release.set(variant.buildType == "release")
            abis.set(rustAbis)
            repoRoot.set(repoDir)
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(cargo, CargoNdk::outputDir)
        variant.sources.assets?.addStaticSourceDirectory(repoDir.resolve("assets").path)
    }
}
