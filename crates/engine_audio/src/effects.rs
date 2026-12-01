//! Эффекты шин (Б-17): реверб, фильтры низких и высоких частот.
//!
//! У каждой шины ([`Bus`]) своя цепочка: фильтр высоких частот → фильтр низких → реверб.
//! Все звуки шины проходят через неё. Меняются на лету — из кода ресурсом [`AudioEffects`]
//! или из консоли CVar `audio.sfx_*` / `audio.music_*` (изменение CVar переписывает ресурс).
//!
//! ```ignore
//! // Игрок нырнул: эффекты глухие, музыка как из-под воды
//! fn dive(mut effects: ResMut<AudioEffects>) {
//!     effects.sfx.low_pass = 600.0;
//!     effects.music.low_pass = 400.0;
//! }
//! // Пещера
//! effects.sfx.reverb = 0.4;
//! effects.sfx.room = 0.85;
//! ```

use engine_core::CVar;
use engine_ecs::prelude::*;

use crate::{AudioOutput, Bus};

/// Эффекты одной шины. По умолчанию — без эффектов.
#[derive(Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Default)]
pub struct BusEffects {
    /// Реверб: доля «отражённого» сигнала, 0..1 (0 — выключен).
    pub reverb: f32,
    /// Размер помещения для реверба, 0..1: чем больше, тем дольше хвост.
    pub room: f32,
    /// Фильтр низких частот: срез, Гц (0 — выключен). «За стеной», «под водой».
    pub low_pass: f32,
    /// Фильтр высоких частот: срез, Гц (0 — выключен). «Рация», «телефон».
    pub high_pass: f32,
}

impl Default for BusEffects {
    fn default() -> Self {
        Self {
            reverb: 0.0,
            room: 0.6,
            low_pass: 0.0,
            high_pass: 0.0,
        }
    }
}

/// Эффекты шин (ресурс). Изменение уходит бэкенду в том же кадре.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Default, Reflect)]
#[reflect(Resource, Default)]
pub struct AudioEffects {
    /// Звуковые эффекты (`Bus::Effects`).
    pub sfx: BusEffects,
    /// Музыка (`Bus::Music`).
    pub music: BusEffects,
}

impl AudioEffects {
    pub fn bus(&self, bus: Bus) -> &BusEffects {
        match bus {
            Bus::Effects => &self.sfx,
            Bus::Music => &self.music,
        }
    }
}

pub static AUDIO_SFX_REVERB: CVar<f32> = CVar::new(
    "audio.sfx_reverb",
    0.0,
    "Реверб эффектов: доля отражений, 0..1",
);
pub static AUDIO_SFX_ROOM: CVar<f32> = CVar::new(
    "audio.sfx_room",
    0.6,
    "Размер помещения для реверба эффектов, 0..1",
);
pub static AUDIO_SFX_LOWPASS: CVar<f32> = CVar::new(
    "audio.sfx_lowpass",
    0.0,
    "Фильтр низких частот эффектов: срез, Гц (0 — выкл)",
);
pub static AUDIO_SFX_HIGHPASS: CVar<f32> = CVar::new(
    "audio.sfx_highpass",
    0.0,
    "Фильтр высоких частот эффектов: срез, Гц (0 — выкл)",
);
pub static AUDIO_MUSIC_REVERB: CVar<f32> = CVar::new(
    "audio.music_reverb",
    0.0,
    "Реверб музыки: доля отражений, 0..1",
);
pub static AUDIO_MUSIC_ROOM: CVar<f32> = CVar::new(
    "audio.music_room",
    0.6,
    "Размер помещения для реверба музыки, 0..1",
);
pub static AUDIO_MUSIC_LOWPASS: CVar<f32> = CVar::new(
    "audio.music_lowpass",
    0.0,
    "Фильтр низких частот музыки: срез, Гц (0 — выкл)",
);
pub static AUDIO_MUSIC_HIGHPASS: CVar<f32> = CVar::new(
    "audio.music_highpass",
    0.0,
    "Фильтр высоких частот музыки: срез, Гц (0 — выкл)",
);

pub(crate) const CVARS: [&CVar<f32>; 8] = [
    &AUDIO_SFX_REVERB,
    &AUDIO_SFX_ROOM,
    &AUDIO_SFX_LOWPASS,
    &AUDIO_SFX_HIGHPASS,
    &AUDIO_MUSIC_REVERB,
    &AUDIO_MUSIC_ROOM,
    &AUDIO_MUSIC_LOWPASS,
    &AUDIO_MUSIC_HIGHPASS,
];

/// Поле ресурса для CVar с номером `index` в [`CVARS`].
fn field(effects: &mut AudioEffects, index: usize) -> &mut f32 {
    let bus = if index < 4 {
        &mut effects.sfx
    } else {
        &mut effects.music
    };
    match index % 4 {
        0 => &mut bus.reverb,
        1 => &mut bus.room,
        2 => &mut bus.low_pass,
        _ => &mut bus.high_pass,
    }
}

/// Изменённые CVar → их поля ресурса (остальные поля, выставленные кодом, не трогаются);
/// ресурс отличается от того, что у бэкенда, → бэкенду. Бэкенд, созданный позже (на Web —
/// после жеста), получает текущие эффекты при первом кадре.
pub(crate) fn apply_effects(
    mut effects: ResMut<AudioEffects>,
    mut output: NonSendMut<AudioOutput>,
    // Версии CVar на прошлом кадре. Начало — 0 (версия нетронутой CVar): эффекты, выставленные
    // игрой при запуске, не затираются значениями по умолчанию
    mut versions: Local<[u64; 8]>,
) {
    for (index, cvar) in CVARS.iter().enumerate() {
        let version = cvar.version();
        if versions[index] != version {
            versions[index] = version;
            let value = cvar.get();
            // Точное сравнение: то же значение не пишется — ресурс не считается изменённым
            if field(&mut effects, index).to_bits() != value.to_bits() {
                *field(&mut effects, index) = value;
            }
        }
    }
    let output = &mut *output;
    let Some(backend) = &mut output.backend else {
        return;
    };
    if output.effects != Some(*effects) {
        for bus in [Bus::Effects, Bus::Music] {
            backend.set_bus_effects(bus, effects.bus(bus));
        }
        output.effects = Some(*effects);
    }
}
