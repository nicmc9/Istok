// Gradle-проект Android (Б-14): GameActivity, место для Java-кода и SDK, APK и AAB.
// Rust собирает cargo-ndk из задачи Gradle (app/build.gradle.kts), ассеты — папка assets
// репозитория. Сборка: ./gradlew assembleDebug (или ../android/build.sh --run).
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "istok"
include(":app")
