package com.istok.sandbox;

import com.google.androidgamesdk.GameActivity;
import com.google.androidgamesdk.gametextinput.State;

/**
 * Точка входа приложения. Всё делает GameActivity: загружает libsandbox.so (имя — в
 * AndroidManifest.xml, meta-data android.app.lib_name), передаёт окно, ввод и экранную
 * клавиатуру в Rust (крейт android-activity).
 *
 * Здесь — Java-код, которому нужен Activity: SDK покупок, рекламы, аналитики, разрешения.
 */
public class MainActivity extends GameActivity {
    // Экранная клавиатура (Б-19). Клавиатура пишет не нажатия клавиш, а состояние поля
    // ввода; winit 0.30 эти события пропускает, а читать поле из Rust через android-activity
    // 0.6.1 небезопасно (нулевой указатель у пустого поля). Поэтому поле копируется сюда,
    // а движок читает эти статические поля через JNI (engine_platform/src/android_text.rs).
    // Имена — договор с движком: нужны в Activity любого приложения на Istok.

    /** Текст поля ввода экранной клавиатуры. */
    public static volatile String istokImeText = "";
    /** Сколько раз нажат Enter (действие клавиатуры). */
    public static volatile int istokImeEnters = 0;
    /** Клавиатура на экране. */
    public static volatile boolean istokImeVisible = false;

    @Override
    public void stateChanged(State newState, boolean dismissed) {
        super.stateChanged(newState, dismissed);
        istokImeText = newState.text;
    }

    @Override
    public void onEditorAction(int action) {
        super.onEditorAction(action);
        istokImeEnters++;
    }

    @Override
    public void onSoftwareKeyboardVisibilityChanged(boolean visible) {
        super.onSoftwareKeyboardVisibilityChanged(visible);
        istokImeVisible = visible;
    }
}
