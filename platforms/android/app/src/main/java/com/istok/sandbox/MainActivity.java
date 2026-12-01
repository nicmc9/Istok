package com.istok.sandbox;

import com.google.androidgamesdk.GameActivity;

/**
 * Точка входа приложения. Всё делает GameActivity: загружает libsandbox.so (имя — в
 * AndroidManifest.xml, meta-data android.app.lib_name), передаёт окно, ввод и экранную
 * клавиатуру в Rust (крейт android-activity).
 *
 * Здесь — Java-код, которому нужен Activity: SDK покупок, рекламы, аналитики, разрешения.
 */
public class MainActivity extends GameActivity {
}
